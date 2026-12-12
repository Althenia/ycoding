mod validation;
use super::goal_answer::{GOAL_VIA, GoalReconsider};
use super::questions::{DeferredAttempts, can_review_deferred};
use super::{Authority, Publisher, Reviews, Wait, state};
use crate::coordination::decisions::{
    Appended, Claim, EscalateRequest, Escalated, Reconsider, Reconsidered, Snapshot, append,
    id_text,
};
use crate::coordination::{Error as CoordError, runtime::DecisionOutcome};
use crate::session::activity::{self, Tracked};
use crate::session::{autonomy, review};
use futures_channel::oneshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
pub(crate) use validation::{active, active as field_active, field_key, progression_value};
pub use validation::{automatic_answer, validate_answer, validate_field, validate_fields};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, ObjectEncoder, form, session_id::SessionId,
    session_review,
};

const RETENTION: u64 = 600_000;
const AUTO_VIA: &str = "auto-answer";

#[derive(Clone, PartialEq)]
struct Fence {
    autonomy: Option<crate::session::autonomy::Snapshot>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Automatic {
    pub via: &'static str,
    pub confidence: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settlement {
    pub automatic: Option<Automatic>,
    pub assessment: Option<form::Assessment>,
    pub source: Option<form::ReplySource>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    NotFound,
    AlreadyExists,
    AlreadySettled,
    InvalidForm(ycoding_schema::LosslessString),
    InvalidAnswer(ycoding_schema::LosslessString),
    Publish(String),
    ReviewFull { limit: usize },
    Review(String),
}
struct Entry {
    order: u64,
    form: form::Info,
    state: form::State,
    automatic: Option<Automatic>,
    source: Option<form::ReplySource>,
    visible: bool,
    failure: Option<Error>,
    settled_at: Option<u64>,
    sender: Option<oneshot::Sender<form::State>>,
    reviewed: Option<autonomy::DecisionMode>,
}

#[derive(Clone, Copy)]
enum Admission {
    Visible,
    Restored,
}

struct Inner {
    authority: Authority,
    publish: Publisher,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    forms: Tracked<BTreeMap<form::Id, Entry>>,
    reviews: OnceLock<Reviews>,
    reviewer: OnceLock<super::reviewer::Reviewer>,
    reconsidering: Arc<Mutex<BTreeSet<form::Id>>>,
    deferred_attempts: DeferredAttempts,
}
#[derive(Clone)]
pub struct Forms(Arc<Inner>);

impl Forms {
    pub(crate) fn native_identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(crate) fn reply_native(
        &self,
        id: &form::Id,
        fingerprint: &str,
        answer: Option<form::Answer>,
        gate: &crate::dots::authority::Gate,
    ) -> Result<(), Error> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let entry = forms
            .get_mut(id)
            .filter(|entry| {
                entry.state == form::State::Pending
                    && entry.visible
                    && crate::dots::authority::fingerprint(&entry.form) == fingerprint
            })
            .ok_or(Error::NotFound)?;
        if let Some(answer) = &answer {
            validate_answer(&entry.form, answer).map_err(Error::InvalidAnswer)?;
        }
        let owner = SessionId::new(entry.form.session_id.clone()).map_err(|_| Error::NotFound)?;
        gate.receipt(
            &self.0.authority.store,
            &owner,
            ycoding_schema::ObjectEncoder::new()
                .field("kind", "form")
                .field("formID", id)
                .field("fingerprint", fingerprint)
                .finish(),
            None,
        )
        .map_err(|_| Error::NotFound)?;
        let source = answer.as_ref().and(gate.source.as_ref()).map(|source| {
            form::ReplySource::decode(&source.encode()).expect("native reply source")
        });
        let published = match &answer {
            Some(answer) => state::emit::<form::Replied>(
                &self.0.publish,
                &form::RepliedData {
                    id: id.clone(),
                    session_id: entry.form.session_id.clone(),
                    answer: answer.clone(),
                    source: source.clone(),
                },
            ),
            None => state::emit::<form::Cancelled>(
                &self.0.publish,
                &form::CancelledData {
                    id: id.clone(),
                    session_id: entry.form.session_id.clone(),
                },
            ),
        };
        close_pending(entry, answer.is_some());
        entry.state = answer.map_or(form::State::Cancelled, form::State::Answered);
        entry.automatic = None;
        entry.source = source;
        entry.settled_at = Some((self.0.clock)());
        if let Some(sender) = entry.sender.take() {
            let _ = sender.send(entry.state.clone());
        }
        published.map_err(Error::Publish)
    }
    pub fn new(authority: Authority, publish: Publisher) -> Self {
        let start = Instant::now();
        Self::with_clock(
            authority,
            publish,
            Arc::new(move || start.elapsed().as_millis() as u64),
        )
    }
    pub fn with_clock(
        authority: Authority,
        publish: Publisher,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self(Arc::new(Inner {
            authority,
            publish,
            clock,
            forms: Tracked::new(BTreeMap::new()),
            reviews: OnceLock::new(),
            reviewer: OnceLock::new(),
            reconsidering: Arc::new(Mutex::new(BTreeSet::new())),
            deferred_attempts: DeferredAttempts::default(),
        }))
    }
    pub fn with_reviews(self, reviews: Reviews) -> Self {
        let _ = self.0.reviews.set(reviews);
        self
    }
    pub fn set_reviewer(&self, reviewer: Arc<crate::resources::decision::Service>) {
        let _ = self
            .0
            .reviewer
            .set(super::reviewer::Reviewer::new(reviewer));
    }
    fn answer_reviewer(&self, info: &form::Info, auto: bool) -> Option<&super::reviewer::Reviewer> {
        self.0.reviewer.get().filter(|reviewer| {
            (auto || reviewer.approvals_enabled()) && !requires_external_ack(info)
        })
    }

    pub async fn resolve_deferred_answer(
        &self,
        item: &session_review::Item,
    ) -> Option<form::Answer> {
        let session = &item.session_id;
        let session_review::Payload::Form(payload) = &item.deferral.payload else {
            return None;
        };
        let info = form::Info::decode(
            &ObjectEncoder::new()
                .field(
                    "id",
                    format!(
                        "frm_{}",
                        item.deferral.item_id.as_lossless().to_utf8().ok()?
                    )
                    .as_str(),
                )
                .field("sessionID", session)
                .field("title", &payload.title)
                .field("fields", &payload.fields)
                .optional("coordinationEscalation", &payload.coordination_escalation)
                .finish(),
        )
        .ok()?;
        let fence = self.fence(session);
        if fence.autonomy.is_none()
            || !self
                .0
                .authority
                .session(session, None)
                .ok()?
                .autonomy
                .can_auto_answer()
        {
            return None;
        }
        let answer = if let Some(answer) = deterministic_goal_answer(&info) {
            answer
        } else {
            if !can_review_deferred(item) {
                return None;
            }
            let reviewer = self.answer_reviewer(&info, true)?;
            if self.0.deferred_attempts.contains(&item.deferral.item_id) {
                return None;
            }
            let invocation_key = format!(
                "deferred-form:{}",
                id_text(&item.deferral.item_id).to_utf8().ok()?
            );
            let super::reviewer::AnswerOutcome::Answered { value, .. } =
                super::reviewer::review_form(
                    reviewer,
                    session,
                    &info,
                    &crate::tools::code_mode::Cancellation::default(),
                    &invocation_key,
                    true,
                )
                .await
            else {
                if self.fence(session) == fence {
                    self.0.deferred_attempts.record(&item.deferral.item_id);
                }
                return None;
            };
            value
        };
        (self.fence(session) == fence && validate_answer(&info, &answer).is_ok()).then_some(answer)
    }

    pub async fn reconcile_autonomy(&self, session: &SessionId) -> Result<(), Error> {
        let fence = self.fence(session);
        if fence.autonomy.is_none() {
            return Ok(());
        }
        let autonomy = self
            .0
            .authority
            .session(session, None)
            .map_err(|error| Error::Review(format!("{error:?}")))?
            .autonomy;
        let auto = autonomy.can_auto_answer();
        if !auto && !autonomy.can_review_answer() {
            return Ok(());
        }
        let entries = self.list_ordered(Some(session.as_lossless()));
        for (order, form) in entries {
            let Some(_claim) = Claim::acquire(&self.0.reconsidering, form.id.clone()) else {
                continue;
            };
            if self.fence(session) != fence {
                break;
            }
            let (answer, automatic) =
                if let Some(answer) = auto.then(|| deterministic_goal_answer(&form)).flatten() {
                    (
                        answer,
                        Automatic {
                            via: AUTO_VIA,
                            confidence: None,
                        },
                    )
                } else {
                    let Some(reviewer) = self.answer_reviewer(&form, auto) else {
                        continue;
                    };
                    {
                        let mut forms = self
                            .0
                            .forms
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        let Some(entry) = forms.get_mut(&form.id).filter(|entry| {
                            entry.order == order
                                && entry.state == form::State::Pending
                                && entry.reviewed != Some(autonomy.answers)
                        }) else {
                            continue;
                        };
                        entry.reviewed = Some(autonomy.answers);
                    }
                    let invocation_key = format!(
                        "form-reconcile:{}",
                        id_text(&form.id).to_utf8().unwrap_or_default()
                    );
                    let super::reviewer::AnswerOutcome::Answered { value, confidence } =
                        super::reviewer::review_form(
                            reviewer,
                            session,
                            &form,
                            &crate::tools::code_mode::Cancellation::default(),
                            &invocation_key,
                            auto,
                        )
                        .await
                    else {
                        continue;
                    };
                    (
                        value,
                        Automatic {
                            via: if auto {
                                AUTO_VIA
                            } else {
                                super::reviewer::APPROVE_FOR_ME_VIA
                            },
                            confidence: Some(confidence),
                        },
                    )
                };
            if validate_answer(&form, &answer).is_err() {
                continue;
            }
            let assessment = self.initial_assessment(&form, Some(session), &autonomy);
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(entry) = forms
                .get_mut(&form.id)
                .filter(|entry| entry.order == order && entry.state == form::State::Pending)
            else {
                continue;
            };
            if self.fence(session) != fence {
                continue;
            }
            if let Some(assessment) = assessment {
                self.record(entry, assessment)?;
            }
            self.reply_entry(entry, answer, Some(automatic))?;
        }
        Ok(())
    }

    pub async fn defer_pending(&self, session: &SessionId) -> Result<usize, Error> {
        self.reconcile_autonomy(session).await?;
        let Some(reviews) = self.0.reviews.get().cloned() else {
            return Ok(0);
        };
        let asked = {
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.expire(&mut forms);
            forms
                .values()
                .filter(|entry| {
                    entry.sender.is_some()
                        && entry.visible
                        && entry.state == form::State::Pending
                        && &entry.form.session_id == session.as_lossless()
                })
                .map(|entry| entry.form.clone())
                .collect::<Vec<_>>()
        };
        let mut deferred = 0;
        for info in asked {
            let item_id = open(&reviews, &info, session_review::Reason::DeferEntry, true).await?;
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(entry) = forms.get_mut(&info.id) else {
                continue;
            };
            if entry.state != form::State::Pending {
                continue;
            }
            state::emit::<form::Deferred>(
                &self.0.publish,
                &form::DeferredData {
                    id: info.id.clone(),
                    session_id: info.session_id.clone(),
                    item_id: item_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
            close_pending(entry, false);
            if entry.reviewed == Some(autonomy::DecisionMode::Auto) {
                self.0.deferred_attempts.record(&item_id);
            }
            entry.state = form::State::Deferred { item_id };
            entry.settled_at = Some((self.0.clock)());
            if let Some(sender) = entry.sender.take() {
                let _ = sender.send(entry.state.clone());
            }
            deferred += 1;
        }
        Ok(deferred)
    }
    fn is_expired(entry: &Entry, now: u64) -> bool {
        entry
            .settled_at
            .is_some_and(|settled| now.saturating_sub(settled) >= RETENTION)
    }
    fn expire(&self, forms: &mut BTreeMap<form::Id, Entry>) {
        let now = (self.0.clock)();
        forms.retain(|_, entry| !Self::is_expired(entry, now));
    }
    pub fn create(&self, mut form: form::Info) -> Result<form::Info, Error> {
        form.assessment = None;
        self.create_pending(form, Admission::Visible)
    }
    pub fn restore(&self, form: form::Info) -> Result<(), Error> {
        self.create_pending(form, Admission::Restored).map(|_| ())
    }
    fn create_pending(&self, form: form::Info, admission: Admission) -> Result<form::Info, Error> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        if forms.contains_key(&form.id) {
            return Err(Error::AlreadyExists);
        }
        validate_fields(&form.fields.0).map_err(Error::InvalidForm)?;
        forms.insert(
            form.id.clone(),
            Entry {
                order: state::next_order(),
                form: form.clone(),
                state: form::State::Pending,
                automatic: None,
                source: None,
                visible: true,
                failure: None,
                settled_at: None,
                sender: None,
                reviewed: None,
            },
        );
        if matches!(admission, Admission::Visible)
            && let Err(error) = state::emit::<form::Created>(
                &self.0.publish,
                &form::CreatedData { form: form.clone() },
            )
        {
            forms.remove(&form.id);
            return Err(Error::Publish(error));
        }
        Ok(form)
    }
    pub fn ask(&self, form: form::Info) -> Result<Wait<form::State>, Error> {
        validate_fields(&form.fields.0).map_err(Error::InvalidForm)?;
        let session = SessionId::decode(&JsonValue::String(form.session_id.clone())).ok();
        let autonomy = session
            .as_ref()
            .and_then(|session| self.0.authority.session(session, None).ok())
            .map(|session| session.autonomy)
            .unwrap_or_default();
        let auto_answer = autonomy.can_auto_answer();
        let fence = session.as_ref().map(|session| self.fence(session));
        let assessment = self.initial_assessment(&form, session.as_ref(), &autonomy);
        let reviews = self.0.reviews.get().cloned();
        let deterministic = auto_answer
            .then(|| deterministic_goal_answer(&form))
            .flatten();
        let reviewer = if (auto_answer && deterministic.is_none()) || autonomy.can_review_answer() {
            self.answer_reviewer(&form, auto_answer)
        } else {
            None
        };
        if let (Some(session_id), Some(reviewer)) = (session.clone(), reviewer.cloned()) {
            let mut form = form;
            form.assessment = assessment;
            let (sender, receiver) = oneshot::channel();
            let order = state::next_order();
            {
                let mut forms = self
                    .0
                    .forms
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                self.expire(&mut forms);
                if forms.contains_key(&form.id) {
                    return Err(Error::AlreadyExists);
                }
                forms.insert(
                    form.id.clone(),
                    Entry {
                        order,
                        form: form.clone(),
                        state: form::State::Pending,
                        automatic: None,
                        source: None,
                        visible: false,
                        failure: None,
                        settled_at: None,
                        sender: Some(sender),
                        reviewed: Some(autonomy.answers),
                    },
                );
            }
            let cancellation = crate::tools::code_mode::Cancellation::default();
            let cancel_task = cancellation.clone();
            let service = self.clone();
            let form_id = form.id.clone();
            let form_for_task = form;
            crate::exec::spawn(async move {
                let invocation_key = format!(
                    "form:{}",
                    id_text(&form_for_task.id).to_utf8().unwrap_or_default()
                );
                let outcome = super::reviewer::review_form(
                    &reviewer,
                    &session_id,
                    &form_for_task,
                    &cancel_task,
                    &invocation_key,
                    auto_answer,
                )
                .await;
                if cancel_task.is_cancelled() {
                    return;
                }
                let fresh_autonomy = service
                    .0
                    .authority
                    .session(&session_id, None)
                    .ok()
                    .map(|session| session.autonomy)
                    .unwrap_or_default();
                let unchanged = fence.as_ref().is_some_and(|initial| {
                    initial.autonomy.is_some() && &service.fence(&session_id) == initial
                }) && fresh_autonomy.answers == autonomy.answers;
                match outcome {
                    super::reviewer::AnswerOutcome::Answered {
                        value: answer,
                        confidence,
                    } if unchanged && validate_answer(&form_for_task, &answer).is_ok() => {
                        let mut forms = service
                            .0
                            .forms
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        service.expire(&mut forms);
                        if let Some(entry) = forms.get_mut(&form_for_task.id).filter(|entry| {
                            entry.order == order && entry.state == form::State::Pending
                        }) {
                            let _ = service.settle_entry(
                                entry,
                                answer,
                                Some(Automatic {
                                    via: if auto_answer {
                                        AUTO_VIA
                                    } else {
                                        super::reviewer::APPROVE_FOR_ME_VIA
                                    },
                                    confidence: Some(confidence),
                                }),
                            );
                        }
                    }
                    other => {
                        let reason = match other {
                            super::reviewer::AnswerOutcome::Escalate(reason) => reason,
                            super::reviewer::AnswerOutcome::Answered { .. } => {
                                session_review::Reason::Unavailable
                            }
                        };
                        if fresh_autonomy.deferred
                            && let Some(reviews) = service.0.reviews.get().cloned()
                        {
                            let opened = open(&reviews, &form_for_task, reason, false).await;
                            let mut forms = service
                                .0
                                .forms
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            service.expire(&mut forms);
                            let Some(entry) = forms.get_mut(&form_for_task.id).filter(|entry| {
                                entry.order == order && entry.state == form::State::Pending
                            }) else {
                                return;
                            };
                            match opened {
                                Ok(item_id) => {
                                    if auto_answer && unchanged {
                                        service.0.deferred_attempts.record(&item_id);
                                    }
                                    let _ = state::emit::<form::Deferred>(
                                        &service.0.publish,
                                        &form::DeferredData {
                                            id: form_for_task.id.clone(),
                                            session_id: form_for_task.session_id.clone(),
                                            item_id: item_id.clone(),
                                        },
                                    );
                                    close_pending(entry, false);
                                    entry.state = form::State::Deferred { item_id };
                                    entry.settled_at = Some((service.0.clock)());
                                    if let Some(sender) = entry.sender.take() {
                                        let _ = sender.send(entry.state.clone());
                                    }
                                }
                                Err(error) => {
                                    close_pending(entry, false);
                                    entry.failure = Some(error);
                                    entry.state = form::State::Cancelled;
                                    entry.settled_at = Some((service.0.clock)());
                                    if let Some(sender) = entry.sender.take() {
                                        let _ = sender.send(form::State::Cancelled);
                                    }
                                }
                            }
                            return;
                        }
                        let mut forms = service
                            .0
                            .forms
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        service.expire(&mut forms);
                        let Some(entry) = forms.get_mut(&form_for_task.id).filter(|entry| {
                            entry.order == order && entry.state == form::State::Pending
                        }) else {
                            return;
                        };
                        if cancel_task.is_cancelled() {
                            return;
                        }
                        entry.visible = true;
                        entry.reviewed = unchanged.then_some(autonomy.answers);
                        if let Err(error) = state::emit::<form::Created>(
                            &service.0.publish,
                            &form::CreatedData {
                                form: entry.form.clone(),
                            },
                        ) {
                            entry.failure = Some(Error::Publish(error));
                            entry.state = form::State::Cancelled;
                            entry.settled_at = Some((service.0.clock)());
                            if let Some(sender) = entry.sender.take() {
                                let _ = sender.send(form::State::Cancelled);
                            }
                        }
                    }
                }
            })
            .detach();
            let cancel_service = self.clone();
            return Ok(Wait::new(receiver, move || {
                cancellation.cancel();
                let _ = cancel_service.cancel(&form_id);
            }));
        }
        let reviewed = autonomy.can_review_answer().then_some(autonomy.answers);
        if autonomy.deferred
            && deterministic.is_none()
            && let Some(reviews) = reviews
        {
            let reason = if requires_external_ack(&form) {
                session_review::Reason::Disabled
            } else if auto_answer || reviewed.is_some() {
                session_review::Reason::Unavailable
            } else {
                session_review::Reason::Disabled
            };
            let mut form = form;
            form.assessment = assessment;
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.expire(&mut forms);
            if forms.contains_key(&form.id) {
                return Err(Error::AlreadyExists);
            }
            let item_id = reviews
                .service
                .open_now(review_input(&reviews, &form, reason, false)?)
                .map(|item| item.deferral.item_id)
                .map_err(review_error)?;
            state::emit::<form::Deferred>(
                &self.0.publish,
                &form::DeferredData {
                    id: form.id.clone(),
                    session_id: form.session_id.clone(),
                    item_id: item_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
            let deferred = form::State::Deferred { item_id };
            forms.insert(
                form.id.clone(),
                Entry {
                    order: state::next_order(),
                    form,
                    state: deferred.clone(),
                    automatic: None,
                    source: None,
                    visible: false,
                    failure: None,
                    settled_at: Some((self.0.clock)()),
                    sender: None,
                    reviewed,
                },
            );
            let (sender, receiver) = oneshot::channel();
            let _ = sender.send(deferred);
            return Ok(Wait::new(receiver, || {}));
        }
        let mut form = form;
        form.assessment = assessment;
        let form = self.create_pending(form, Admission::Visible)?;
        let (sender, receiver) = oneshot::channel();
        {
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let entry = forms.get_mut(&form.id).expect("just created form");
            entry.reviewed = reviewed;
            if entry.state != form::State::Pending {
                let _ = sender.send(entry.state.clone());
            } else {
                entry.sender = Some(sender);
            }
        }
        if let Some(answer) = deterministic {
            let unchanged = || match (&session, &fence) {
                (Some(session), Some(fence)) => self.fence(session) == *fence,
                _ => true,
            };
            let origin = Automatic {
                via: AUTO_VIA,
                confidence: None,
            };
            match self.reply_with_origin(&form.id, answer, Some(origin), unchanged) {
                Ok(()) | Err(Error::AlreadySettled) => {}
                Err(error) => return Err(error),
            }
        }
        let service = self.clone();
        let id = form.id;
        Ok(Wait::new(receiver, move || {
            let _ = service.cancel(&id);
        }))
    }
    pub fn get(&self, id: &form::Id) -> Result<form::Info, Error> {
        let forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = (self.0.clock)();
        forms
            .get(id)
            .filter(|entry| !Self::is_expired(entry, now))
            .map(|entry| entry.form.clone())
            .ok_or(Error::NotFound)
    }
    pub fn state(&self, id: &form::Id) -> Result<form::State, Error> {
        let forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = (self.0.clock)();
        forms
            .get(id)
            .filter(|entry| !Self::is_expired(entry, now))
            .map(|entry| entry.state.clone())
            .ok_or(Error::NotFound)
    }
    /// Publishes the Sessions with a visible pending Form whenever the set
    /// changes. Expiry applies only to settled Forms, so it never changes the set.
    pub fn bind_live(&self, source: activity::Source) {
        self.0.forms.bind(move |forms| {
            source.publish(
                forms
                    .values()
                    .filter(|entry| entry.visible && entry.state == form::State::Pending)
                    .map(|entry| entry.form.session_id.clone())
                    .collect(),
            )
        });
    }

    pub fn list(&self, session: Option<&ycoding_schema::LosslessString>) -> Vec<form::Info> {
        self.list_ordered(session)
            .into_iter()
            .map(|(_, form)| form)
            .collect()
    }
    pub fn list_ordered(
        &self,
        session: Option<&ycoding_schema::LosslessString>,
    ) -> Vec<(u64, form::Info)> {
        let forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = (self.0.clock)();
        let mut pending = forms
            .values()
            .filter(|entry| {
                !Self::is_expired(entry, now)
                    && entry.visible
                    && entry.state == form::State::Pending
                    && session.is_none_or(|session| &entry.form.session_id == session)
            })
            .map(|entry| (entry.order, entry.form.clone()))
            .collect::<Vec<_>>();
        pending.sort_by_key(|(order, _)| *order);
        pending
    }
    pub fn snapshot(&self, id: &form::Id) -> Option<Snapshot<form::Info>> {
        let forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = (self.0.clock)();
        forms
            .get(id)
            .filter(|entry| {
                !Self::is_expired(entry, now)
                    && entry.visible
                    && entry.state == form::State::Pending
            })
            .map(|entry| Snapshot {
                order: entry.order,
                fingerprint: fingerprint_of(&entry.form),
                request: entry.form.clone(),
            })
    }
    pub fn snapshots(&self, session: &SessionId, limit: usize) -> Vec<Snapshot<form::Info>> {
        self.snapshots_in(std::slice::from_ref(session), limit)
    }
    pub fn snapshots_in(&self, sessions: &[SessionId], limit: usize) -> Vec<Snapshot<form::Info>> {
        let mut snapshots = self
            .list_ordered(None)
            .into_iter()
            .filter(|(_, form)| {
                sessions
                    .iter()
                    .any(|session| session.as_lossless() == &form.session_id)
            })
            .map(|(order, form)| Snapshot {
                order,
                fingerprint: fingerprint_of(&form),
                request: form,
            })
            .collect::<Vec<_>>();
        snapshots.truncate(limit);
        snapshots
    }
    pub async fn reconsider(
        &self,
        id: &form::Id,
        input: Reconsider<form::Info>,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let (info, order) = {
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.expire(&mut forms);
            let Some(entry) = forms.get(id).filter(|entry| {
                entry.state == form::State::Pending && &fingerprint_of(&entry.form) == fingerprint
            }) else {
                return Ok(Reconsidered::stale(fingerprint));
            };
            if !entry.visible {
                return Ok(Reconsidered::escalated(
                    fingerprint,
                    "native-assessment-in-progress",
                ));
            }
            (entry.form.clone(), entry.order)
        };
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "native-assessment-in-progress",
            ));
        };
        if !(input.gate.validate)(info.clone()).await {
            return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
        }
        let escalate = |reason: &str| Ok(Reconsidered::escalated(fingerprint, reason));
        if requires_external_ack(&info) {
            return escalate("answer-required");
        }
        let Ok(session) = SessionId::new(info.session_id.clone()) else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        let authority = match self.0.authority.session(&session, None) {
            Ok(authority) => authority,
            Err(state::Error::NotFound(_)) => return Ok(Reconsidered::stale(fingerprint)),
            Err(state::Error::Store(error)) => return Err(CoordError::Store(error)),
            Err(error) => return Err(CoordError::refused(format!("{error:?}"))),
        };
        let fence = self.fence(&session);
        if fence.autonomy.is_none() {
            return escalate("native-assessment-unavailable");
        }
        let auto = authority.autonomy.can_auto_answer();
        let confident = input.confidence.is_none_or(|confidence| {
            confidence.is_finite() && confidence >= super::ANSWER_THRESHOLD
        });
        if input.answer.is_some() && !confident {
            return escalate("low-confidence");
        }
        if input.answer.is_none() && !auto {
            return escalate("answer-required");
        }
        let (answer, via, confidence) = match input.answer.clone() {
            Some(answer) => (answer, "coordination", input.confidence),
            None => match deterministic_goal_answer(&info) {
                Some(answer) => (answer, AUTO_VIA, None),
                None => return escalate("refused"),
            },
        };
        if !(input.gate.validate)(info.clone()).await {
            return escalate("delegation-invalid");
        }
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let Some(entry) = forms.get_mut(id).filter(|entry| {
            entry.order == order
                && entry.visible
                && entry.state == form::State::Pending
                && &fingerprint_of(&entry.form) == fingerprint
        }) else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.current)() {
            return escalate("delegation-invalid");
        }
        if self.fence(&session) != fence {
            return escalate("stale-assessment");
        }
        if validate_answer(&entry.form, &answer).is_err() {
            return escalate("invalid-answer");
        }
        let source = input.source.reply_source(via, confidence)?;
        self.settle_answered(id, entry, answer, source.clone())?;
        let mut settled = Reconsidered::settled(fingerprint, DecisionOutcome::Allowed, via);
        settled.confidence = confidence;
        settled.source = Some(source);
        Ok(settled)
    }
    fn settle_answered(
        &self,
        id: &form::Id,
        entry: &mut Entry,
        answer: form::Answer,
        source: form::ReplySource,
    ) -> Result<(), CoordError> {
        state::emit::<form::Replied>(
            &self.0.publish,
            &form::RepliedData {
                id: id.clone(),
                session_id: entry.form.session_id.clone(),
                answer: answer.clone(),
                source: Some(source.clone()),
            },
        )
        .map_err(CoordError::refused)?;
        close_pending(entry, true);
        entry.state = form::State::Answered(answer);
        entry.source = Some(source);
        entry.settled_at = Some((self.0.clock)());
        if let Some(sender) = entry.sender.take() {
            let _ = sender.send(entry.state.clone());
        }
        Ok(())
    }
    pub async fn reconsider_goal(
        &self,
        id: &form::Id,
        input: GoalReconsider<form::Info, form::Answer>,
    ) -> Result<Reconsidered, CoordError> {
        let info = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .map(|entry| entry.form.clone());
        if info
            .as_ref()
            .and_then(|info| SessionId::new(info.session_id.clone()).ok())
            .is_some_and(|session| {
                self.0
                    .authority
                    .session(&session, None)
                    .is_ok_and(|authority| authority.autonomy.can_auto_answer())
            })
        {
            return self
                .reconsider(
                    id,
                    Reconsider {
                        fingerprint: input.fingerprint,
                        source: input.source,
                        gate: input.gate,
                        decision: None,
                        answer: None,
                        confidence: None,
                    },
                )
                .await;
        }
        let fingerprint = &input.fingerprint;
        let escalate = |reason: &str| Ok(Reconsidered::escalated(fingerprint, reason));
        let (info, order) = {
            let mut forms = self
                .0
                .forms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.expire(&mut forms);
            let Some(entry) = forms.get(id).filter(|entry| {
                entry.state == form::State::Pending && &fingerprint_of(&entry.form) == fingerprint
            }) else {
                return Ok(Reconsidered::stale(fingerprint));
            };
            if !entry.visible {
                return escalate("native-assessment-in-progress");
            }
            (entry.form.clone(), entry.order)
        };
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return escalate("native-assessment-in-progress");
        };
        if !(input.gate.validate)(info.clone()).await {
            return escalate("delegation-invalid");
        }
        if input.answer.is_some()
            && input.confidence.is_some_and(|confidence| {
                !confidence.is_finite() || confidence < super::ANSWER_THRESHOLD
            })
        {
            return escalate("low-confidence");
        }
        let Ok(session) = SessionId::new(info.session_id.clone()) else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        match self.0.authority.session(&session, None) {
            Ok(_) => {}
            Err(state::Error::NotFound(_)) => return Ok(Reconsidered::stale(fingerprint)),
            Err(state::Error::Store(error)) => return Err(CoordError::Store(error)),
            Err(error) => return Err(CoordError::refused(format!("{error:?}"))),
        }
        let fence = self.fence(&session);
        if requires_external_ack(&info) {
            return escalate("answer-required");
        }
        if self.answer_reviewer(&info, true).is_some()
            && self
                .0
                .authority
                .session(&session, None)
                .is_ok_and(|authority| authority.autonomy.can_auto_answer())
        {
            return escalate("stale-assessment");
        }
        let (answer, via) = match input.answer.clone() {
            Some(answer) => {
                if validate_answer(&info, &answer).is_err() {
                    return escalate("invalid-answer");
                }
                (answer, GOAL_VIA)
            }
            None => match deterministic_goal_answer(&info) {
                Some(answer) => (answer, "auto-answer"),
                None => return escalate("refused"),
            },
        };
        if !(input.gate.validate)(info.clone()).await {
            return escalate("delegation-invalid");
        }
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let Some(entry) = forms.get_mut(id).filter(|entry| {
            entry.order == order
                && entry.visible
                && entry.state == form::State::Pending
                && &fingerprint_of(&entry.form) == fingerprint
        }) else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.current)() {
            return escalate("delegation-invalid");
        }
        if fence.autonomy.is_none() || self.fence(&session).autonomy != fence.autonomy {
            return escalate("stale-assessment");
        }
        let confidence = (via == GOAL_VIA).then_some(input.confidence).flatten();
        let source = input.source.reply_source(via, confidence)?;
        self.settle_answered(id, entry, answer, source.clone())?;
        let mut settled = Reconsidered::settled(fingerprint, DecisionOutcome::Allowed, via);
        settled.confidence = confidence;
        settled.source = Some(source);
        Ok(settled)
    }
    pub fn escalate(&self, id: &form::Id, input: EscalateRequest) -> Result<Escalated, CoordError> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let Some(entry) = forms.get_mut(id).filter(|entry| {
            entry.visible
                && &entry.form.session_id == input.session_id.as_lossless()
                && fingerprint_of(&entry.form) == input.fingerprint
        }) else {
            return Ok(Escalated::stale());
        };
        if let form::State::Deferred { item_id } = &entry.state {
            return Ok(Escalated::deferred(
                item_id,
                entry.form.coordination_escalation.clone(),
            ));
        }
        if entry.state != form::State::Pending || !(input.current)() {
            return Ok(Escalated::stale());
        }
        let appended = append(entry.form.coordination_escalation.as_ref(), &input.source);
        let Appended::Added(value) = &appended else {
            return Ok(Escalated::appended(appended));
        };
        entry.form.coordination_escalation = Some(value.clone());
        state::emit::<ycoding_schema::coordination::event::RequestEscalated>(
            &self.0.publish,
            &ycoding_schema::coordination::RequestEscalatedData {
                session_id: input.session_id.clone(),
                root_session_id: None,
                kind: ycoding_schema::coordination::RequestKind::Question,
                request_id: id_text(id),
                coordination_escalation: value.clone(),
            },
        )
        .map_err(CoordError::refused)?;
        Ok(Escalated::appended(appended))
    }
    pub fn reply(&self, id: &form::Id, answer: form::Answer) -> Result<(), Error> {
        self.reply_with_origin(id, answer, None, || true)
    }
    pub fn answered_automatically(&self, id: &form::Id) -> Result<bool, Error> {
        self.settlement(id)
            .map(|settlement| settlement.automatic.is_some())
    }
    pub fn settlement(&self, id: &form::Id) -> Result<Settlement, Error> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        forms
            .get(id)
            .map(|entry| Settlement {
                automatic: entry.automatic.clone(),
                assessment: entry.form.assessment.clone(),
                source: entry.source.clone(),
            })
            .ok_or(Error::NotFound)
    }
    fn reply_with_origin(
        &self,
        id: &form::Id,
        answer: form::Answer,
        automatic: Option<Automatic>,
        current: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let entry = forms.get_mut(id).ok_or(Error::NotFound)?;
        if entry.state == form::State::Pending && !current() {
            return Ok(());
        }
        self.reply_entry(entry, answer, automatic)
    }
    fn reply_entry(
        &self,
        entry: &mut Entry,
        answer: form::Answer,
        automatic: Option<Automatic>,
    ) -> Result<(), Error> {
        if entry.state != form::State::Pending {
            return Err(Error::AlreadySettled);
        }
        if !entry.visible {
            return Err(Error::NotFound);
        }
        self.settle_entry(entry, answer, automatic)
    }
    fn settle_entry(
        &self,
        entry: &mut Entry,
        answer: form::Answer,
        automatic: Option<Automatic>,
    ) -> Result<(), Error> {
        if entry.state != form::State::Pending {
            return Err(Error::AlreadySettled);
        }
        validate_answer(&entry.form, &answer).map_err(Error::InvalidAnswer)?;
        state::emit::<form::Replied>(
            &self.0.publish,
            &form::RepliedData {
                source: None,
                id: entry.form.id.clone(),
                session_id: entry.form.session_id.clone(),
                answer: answer.clone(),
            },
        )
        .map_err(Error::Publish)?;
        close_pending(entry, true);
        entry.state = form::State::Answered(answer);
        entry.automatic = automatic;
        entry.settled_at = Some((self.0.clock)());
        if let Some(sender) = entry.sender.take() {
            let _ = sender.send(entry.state.clone());
        }
        Ok(())
    }
    pub fn failure(&self, id: &form::Id) -> Option<Error> {
        self.0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .and_then(|entry| entry.failure.clone())
    }
    pub fn cancel(&self, id: &form::Id) -> Result<(), Error> {
        self.cancel_with_failure(id, None)
    }
    fn cancel_with_failure(&self, id: &form::Id, failure: Option<Error>) -> Result<(), Error> {
        let mut forms = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.expire(&mut forms);
        let entry = forms.get_mut(id).ok_or(Error::NotFound)?;
        if entry.state != form::State::Pending {
            return Err(Error::AlreadySettled);
        }
        if entry.visible {
            state::emit::<form::Cancelled>(
                &self.0.publish,
                &form::CancelledData {
                    id: id.clone(),
                    session_id: entry.form.session_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
        }
        close_pending(entry, false);
        entry.state = form::State::Cancelled;
        entry.failure = failure;
        entry.settled_at = Some((self.0.clock)());
        if let Some(sender) = entry.sender.take() {
            let _ = sender.send(entry.state.clone());
        }
        Ok(())
    }
    pub fn has_pending(&self) -> bool {
        self.0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .any(|entry| entry.state == form::State::Pending)
    }
    pub fn cancel_session(&self, session: &SessionId) -> Vec<Error> {
        let ids = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|(_, entry)| {
                entry.state == form::State::Pending
                    && &entry.form.session_id == session.as_lossless()
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| match self.cancel(&id) {
                Ok(()) | Err(Error::AlreadySettled) => None,
                Err(error) => Some(error),
            })
            .collect()
    }
    pub fn shutdown(&self) -> Vec<Error> {
        let pending = self
            .0
            .forms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|(_, entry)| entry.state == form::State::Pending)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        pending
            .into_iter()
            .filter_map(|id| self.cancel(&id).err())
            .collect()
    }

    fn fence(&self, session: &SessionId) -> Fence {
        Fence {
            autonomy: self.0.authority.store.snapshot().ok().and_then(|snapshot| {
                crate::session::autonomy::inherited_in(&snapshot, session).ok()
            }),
        }
    }
    fn answers_source(
        &self,
        form: &form::Info,
        session: Option<&SessionId>,
    ) -> ycoding_schema::LosslessString {
        session
            .and_then(|session| {
                crate::session::autonomy::Service::new(self.0.authority.store.clone())
                    .resolve(session)
                    .ok()
            })
            .and_then(|resolved| resolved.inherited.answers)
            .unwrap_or_else(|| form.session_id.clone())
    }
    fn initial_assessment(
        &self,
        form: &form::Info,
        session: Option<&SessionId>,
        autonomy: &crate::session::autonomy::Effective,
    ) -> Option<form::Assessment> {
        if !assessable(form) {
            return None;
        }
        let mode = answers_mode(autonomy);
        let (status, reason) = if requires_external_ack(form) {
            (
                form::FieldAssessmentStatus::NotAssessed,
                "External acknowledgements require an explicit reply.",
            )
        } else if autonomy.can_auto_answer() && self.answer_reviewer(form, true).is_some() {
            (
                form::FieldAssessmentStatus::NotAssessed,
                "Auto uses explicit defaults or a unique Recommended option when available, and a helper model for remaining answers.",
            )
        } else if autonomy.can_auto_answer() {
            (
                form::FieldAssessmentStatus::NotAssessed,
                "Auto uses explicit defaults or a unique Recommended option. Without an available helper, other answers stay open.",
            )
        } else if autonomy.can_review_answer() {
            (
                form::FieldAssessmentStatus::NotAssessed,
                "Approve for me evaluates questions with a reviewer model and escalates to you on risk or uncertainty.",
            )
        } else {
            (
                form::FieldAssessmentStatus::NotAssessed,
                "Manual answers require your decision; no model assessment.",
            )
        };
        Some(form::Assessment {
            mode,
            source_session_id: self.answers_source(form, session),
            fields: form
                .fields
                .0
                .iter()
                .filter(|field| option_field(field).is_some())
                .map(|field| field_entry(validation::field_key(field), status, reason))
                .collect(),
        })
    }
    fn record(&self, entry: &mut Entry, assessment: form::Assessment) -> Result<(), Error> {
        let assessment = match form::Assessment::decode(&assessment.encode()) {
            Ok(valid) => valid,
            Err(_) => form::Assessment {
                fields: assessment
                    .fields
                    .iter()
                    .map(|field| {
                        field_entry(
                            &field.key,
                            form::FieldAssessmentStatus::Unavailable,
                            "The assessment failed validation.",
                        )
                    })
                    .collect(),
                ..assessment
            },
        };
        entry.form.assessment = Some(assessment.clone());
        if entry.visible {
            state::emit::<form::Assessed>(
                &self.0.publish,
                &form::AssessedData {
                    id: entry.form.id.clone(),
                    session_id: entry.form.session_id.clone(),
                    assessment,
                },
            )
            .map_err(Error::Publish)?;
        }
        Ok(())
    }
}

pub fn deterministic_goal_answer(form: &form::Info) -> Option<form::Answer> {
    validate_fields(&form.fields.0).ok()?;
    automatic_answer(form).filter(|answer| !answer.0.is_empty())
}

pub(crate) fn requires_external_ack(form: &form::Info) -> bool {
    form.fields
        .0
        .iter()
        .any(|field| matches!(field, form::Field::External(_)))
}

fn answers_mode(autonomy: &crate::session::autonomy::Effective) -> form::AssessmentMode {
    if autonomy.can_auto_answer() {
        form::AssessmentMode::Auto
    } else if autonomy.can_review_answer() {
        form::AssessmentMode::ApproveForMe
    } else {
        form::AssessmentMode::Manual
    }
}

fn option_field(field: &form::Field) -> Option<(bool, &[form::Option])> {
    match field {
        form::Field::String(field) => field
            .options
            .as_deref()
            .filter(|options| !options.is_empty())
            .map(|options| (false, options)),
        form::Field::Multiselect(field) if !field.options.is_empty() => {
            Some((true, field.options.as_slice()))
        }
        _ => None,
    }
}

fn assessable(form: &form::Info) -> bool {
    validation::question_form(form)
        && form
            .fields
            .0
            .iter()
            .any(|field| option_field(field).is_some())
}

fn field_entry(
    key: &ycoding_schema::LosslessString,
    status: form::FieldAssessmentStatus,
    reason: &str,
) -> form::FieldAssessment {
    form::FieldAssessment {
        key: key.clone(),
        status,
        reason: reason.into(),
        grades: None,
        recommendation: None,
        confidence: None,
    }
}

fn close_pending(entry: &mut Entry, answered: bool) {
    let reason = if answered {
        "Answered before assessment settled."
    } else {
        "Request closed before assessment settled."
    };
    if let Some(assessment) = &mut entry.form.assessment {
        for field in &mut assessment.fields {
            if field.status == form::FieldAssessmentStatus::Pending {
                let key = field.key.clone();
                *field = field_entry(&key, form::FieldAssessmentStatus::NotAssessed, reason);
            }
        }
    }
}

fn review_input(
    reviews: &Reviews,
    form: &form::Info,
    reason: session_review::Reason,
    conversion: bool,
) -> Result<review::OpenInput, Error> {
    Ok(review::OpenInput {
        session_id: SessionId::decode(&JsonValue::String(form.session_id.clone()))
            .map_err(|_| Error::NotFound)?,
        kind: session_review::Kind::Question,
        reason,
        choice: None,
        confidence: None,
        grades: None,
        origin: super::request_origin(&form.id),
        payload: session_review::Payload::Form(session_review::FormPayload {
            title: form.title.clone(),
            fields: form.fields.0.clone(),
            question_tool: false,
            coordination_escalation: crate::process::guardrails::redacted_escalation(
                form.coordination_escalation.as_ref(),
            ),
        }),
        limit: reviews.limit,
        conversion,
        created: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis() as i64,
    })
}

async fn open(
    reviews: &Reviews,
    form: &form::Info,
    reason: session_review::Reason,
    conversion: bool,
) -> Result<session_review::Id, Error> {
    reviews
        .service
        .open(review_input(reviews, form, reason, conversion)?)
        .await
        .map(|item| item.deferral.item_id)
        .map_err(review_error)
}

fn review_error(error: review::Error) -> Error {
    match error {
        review::Error::Full { limit, .. } => Error::ReviewFull { limit },
        other => Error::Review(other.to_string()),
    }
}

fn fingerprint_of(form: &form::Info) -> ycoding_schema::LosslessString {
    let identity = ycoding_schema::ObjectEncoder::new()
        .field("sessionID", &form.session_id)
        .field("title", &form.title)
        .field("fields", &form.fields)
        .finish();
    crate::session::prompt_cache::sha256(&crate::session::prompt_cache::canonical_json(&identity))
        .into()
}
