use super::{
    ANSWER_THRESHOLD, Authority, Publisher, Reviews, Wait,
    goal_answer::{GOAL_VIA, GoalReconsider},
    state,
};
use crate::session::activity::{self, Tracked};
use crate::{
    coordination::{
        Error as CoordError,
        decisions::{Claim, Reconsider, Reconsidered, Snapshot, id_text},
        runtime::DecisionOutcome,
    },
    session::{autonomy, review},
    tools::code_mode::Cancellation,
};
use futures_channel::oneshot;
use futures_util::FutureExt as _;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, OnceLock},
};
use ycoding_schema::{
    DomainDecode, ObjectEncoder, question, session_id::SessionId, session_review,
};

pub mod spending;

#[derive(Debug)]
pub enum Error {
    NotFound,
    Duplicate,
    Rejected,
    Publish(String),
    Deferred { item_id: session_review::Id },
    ReviewFull { limit: usize },
    Review(review::Error),
}
struct Pending {
    spending: Option<Arc<spending::Approval>>,
    order: u64,
    request: question::Request,
    sender: oneshot::Sender<Result<Vec<question::Answer>, Error>>,
    reviewed: Option<autonomy::DecisionMode>,
}
struct Inner {
    spending_policy: Option<spending::LocationPolicy>,
    authority: Authority,
    publish: Publisher,
    pending: Tracked<BTreeMap<question::Id, Pending>>,
    reviews: OnceLock<Reviews>,
    reviewer: OnceLock<super::reviewer::Reviewer>,
    reconsidering: Arc<Mutex<BTreeSet<question::Id>>>,
    deferred_attempts: DeferredAttempts,
}
#[derive(Clone)]
pub struct Questions(Arc<Inner>);
pub enum Admission {
    Answered(Vec<question::Answer>),
    Pending(Wait<Result<Vec<question::Answer>, Error>>),
}

impl Questions {
    pub(crate) fn native_identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(crate) fn reply_native(
        &self,
        id: &question::Id,
        fingerprint: &str,
        answers: Option<Vec<question::Answer>>,
        gate: &crate::dots::authority::Gate,
    ) -> Result<(), Error> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = pending
            .get(id)
            .filter(|item| crate::dots::authority::fingerprint(&item.request) == fingerprint)
            .ok_or(Error::NotFound)?;
        if item.spending.is_some() {
            return Err(Error::Rejected);
        }
        if let Some(answers) = &answers
            && invalid_answers(&item.request, answers)
        {
            return Err(Error::NotFound);
        }
        gate.receipt(
            &self.0.authority.store,
            &item.request.session_id,
            ObjectEncoder::new()
                .field("kind", "question")
                .field("requestID", id)
                .field("fingerprint", fingerprint)
                .finish(),
            None,
        )
        .map_err(|_| Error::NotFound)?;
        let published = match &answers {
            Some(answers) => state::emit::<question::Replied>(
                &self.0.publish,
                &question::RepliedData {
                    session_id: item.request.session_id.clone(),
                    request_id: id.clone(),
                    answers: answers.clone(),
                },
            ),
            None => state::emit::<question::Rejected>(
                &self.0.publish,
                &question::RejectedData {
                    session_id: item.request.session_id.clone(),
                    request_id: id.clone(),
                },
            ),
        };
        let item = pending.remove(id).expect("pending question held by lock");
        let _ = item.sender.send(answers.ok_or(Error::Rejected));
        published.map_err(Error::Publish)
    }
    pub fn new(authority: Authority, publish: Publisher) -> Self {
        Self::build(authority, publish, None)
    }
    pub fn for_location(
        authority: Authority,
        publish: Publisher,
        permissions: super::permissions::Permissions,
        location: ycoding_schema::location::Ref,
    ) -> Self {
        Self::build(
            authority,
            publish,
            Some(spending::LocationPolicy {
                permissions,
                location,
            }),
        )
    }
    fn build(
        authority: Authority,
        publish: Publisher,
        spending_policy: Option<spending::LocationPolicy>,
    ) -> Self {
        Self(Arc::new(Inner {
            authority,
            spending_policy,
            publish,
            pending: Tracked::new(BTreeMap::new()),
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

    async fn off_reactor<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, ycoding_store::Error> {
        let service = self.clone();
        crate::exec::spawn_blocking(move || work(&service))
            .await
            .map_err(|_| ycoding_store::Error::Closed)
    }

    async fn read_autonomy(
        &self,
        id: &SessionId,
    ) -> Option<(autonomy::Snapshot, autonomy::Effective)> {
        let id = id.clone();
        self.off_reactor(move |service| {
            Some((
                service.autonomy_fence(&id)?,
                service.0.authority.session(&id, None).ok()?.autonomy,
            ))
        })
        .await
        .ok()
        .flatten()
    }

    fn autonomy_fence(&self, session: &SessionId) -> Option<autonomy::Snapshot> {
        self.0
            .authority
            .store
            .snapshot()
            .ok()
            .and_then(|snapshot| autonomy::inherited_in(&snapshot, session).ok())
    }

    pub(crate) fn reviewer(&self) -> Option<&super::reviewer::Reviewer> {
        self.0.reviewer.get()
    }

    pub async fn resolve_deferred_answer(
        &self,
        item: &session_review::Item,
    ) -> Option<Vec<question::Answer>> {
        let session = &item.session_id;
        let session_review::Payload::Question(payload) = &item.deferral.payload else {
            return None;
        };
        let request = question::Request {
            id: question::Id::decode(&ycoding_schema::JsonValue::String(
                format!(
                    "que_{}",
                    item.deferral.item_id.as_lossless().to_utf8().ok()?
                )
                .into(),
            ))
            .ok()?,
            session_id: session.clone(),
            questions: payload.questions.clone(),
            tool: None,
        };
        let (fence, effective) = self.read_autonomy(session).await?;
        if !effective.can_auto_answer() {
            return None;
        }
        let answers = if let Some(answers) = deterministic_goal_answers(&request) {
            answers
        } else {
            if !can_review_deferred(item) {
                return None;
            }
            let reviewer = self.reviewer()?;
            if self.0.deferred_attempts.contains(&item.deferral.item_id) {
                return None;
            }
            let invocation_key = format!(
                "deferred-question:{}",
                id_text(&item.deferral.item_id).to_utf8().ok()?
            );
            let super::reviewer::AnswerOutcome::Answered { value, .. } =
                super::reviewer::review_question(
                    reviewer,
                    session,
                    &request,
                    &Cancellation::default(),
                    &invocation_key,
                    true,
                )
                .await
            else {
                if self
                    .read_autonomy(session)
                    .await
                    .as_ref()
                    .map(|(fence, _)| fence)
                    == Some(&fence)
                {
                    self.0.deferred_attempts.record(&item.deferral.item_id);
                }
                return None;
            };
            value
        };
        (self
            .read_autonomy(session)
            .await
            .as_ref()
            .map(|(fence, _)| fence)
            == Some(&fence)
            && !invalid_answers(&request, &answers))
        .then_some(answers)
    }

    pub async fn reconcile_autonomy(&self, session: &SessionId) -> Result<(), Error> {
        let Some((fence, effective)) = self.read_autonomy(session).await else {
            return Ok(());
        };
        let auto = effective.can_auto_answer();
        if !auto && !effective.can_review_answer() {
            return Ok(());
        }
        let reviewer = if auto {
            self.reviewer()
        } else {
            self.reviewer()
                .filter(|reviewer| reviewer.approvals_enabled())
        };
        let entries = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|entry| entry.spending.is_none() && &entry.request.session_id == session)
            .map(|entry| (entry.request.clone(), entry.order))
            .collect::<Vec<_>>();
        for (request, order) in entries {
            let Some(_claim) = Claim::acquire(&self.0.reconsidering, request.id.clone()) else {
                continue;
            };
            if self
                .read_autonomy(session)
                .await
                .as_ref()
                .map(|(fence, _)| fence)
                != Some(&fence)
            {
                break;
            }
            let answers = if let Some(answers) =
                auto.then(|| deterministic_goal_answers(&request)).flatten()
            {
                answers
            } else {
                let Some(reviewer) = reviewer else { continue };
                {
                    let mut pending = self
                        .0
                        .pending
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let Some(item) = pending.get_mut(&request.id).filter(|item| {
                        item.order == order && item.reviewed != Some(effective.answers)
                    }) else {
                        continue;
                    };
                    item.reviewed = Some(effective.answers);
                }
                let invocation_key = format!(
                    "question-reconcile:{}",
                    id_text(&request.id).to_utf8().unwrap_or_default()
                );
                let super::reviewer::AnswerOutcome::Answered { value, .. } =
                    super::reviewer::review_question(
                        reviewer,
                        session,
                        &request,
                        &Cancellation::default(),
                        &invocation_key,
                        auto,
                    )
                    .await
                else {
                    continue;
                };
                value
            };
            if invalid_answers(&request, &answers) {
                continue;
            }
            let owner = session.clone();
            let fence = fence.clone();
            self.off_reactor(move |service| {
                let mut pending = service
                    .0
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(item) = pending
                    .get(&request.id)
                    .filter(|item| item.order == order && item.spending.is_none())
                else {
                    return Ok(());
                };
                if service.autonomy_fence(&owner).as_ref() != Some(&fence) {
                    return Ok(());
                }
                state::emit::<question::Replied>(
                    &service.0.publish,
                    &question::RepliedData {
                        session_id: item.request.session_id.clone(),
                        request_id: request.id.clone(),
                        answers: answers.clone(),
                    },
                )
                .map_err(Error::Publish)?;
                let item = pending
                    .remove(&request.id)
                    .expect("pending question held by lock");
                let _ = item.sender.send(Ok(answers));
                Ok::<_, Error>(())
            })
            .await
            .map_err(|error| Error::Review(review::Error::Store(error)))??;
        }
        Ok(())
    }

    pub async fn defer_pending(&self, session: &SessionId) -> Result<usize, Error> {
        self.reconcile_autonomy(session).await?;
        let Some(reviews) = self.0.reviews.get().cloned() else {
            return Ok(0);
        };
        let items = {
            let mut pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids = pending
                .iter()
                .filter(|(_, item)| item.spending.is_none() && &item.request.session_id == session)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.iter()
                .filter_map(|id| pending.remove(id))
                .collect::<Vec<_>>()
        };
        let mut deferred = 0;
        for item in items {
            let outcome = defer(
                &self.0.publish,
                &reviews,
                &item.request,
                session_review::Reason::DeferEntry,
                true,
            )
            .await;
            if let Err(Error::Deferred { item_id }) = &outcome {
                if item.reviewed == Some(autonomy::DecisionMode::Auto) {
                    self.0.deferred_attempts.record(item_id);
                }
                deferred += 1;
            }
            let _ = item.sender.send(outcome);
        }
        Ok(deferred)
    }
    pub fn ask(&self, request: question::Request) -> Result<Admission, Error> {
        let autonomy = self
            .0
            .authority
            .session(&request.session_id, None)
            .ok()
            .map(|session| session.autonomy)
            .unwrap_or_default();
        let auto_answer = autonomy.can_auto_answer();
        if auto_answer && let Some(answers) = deterministic_goal_answers(&request) {
            return Ok(Admission::Answered(answers));
        }
        let invalid = invalid_for_automatic_answer(&request);
        let reviewed = if invalid {
            None
        } else if auto_answer {
            self.reviewer()
        } else if autonomy.can_review_answer() {
            self.reviewer()
                .filter(|reviewer| reviewer.approvals_enabled())
        } else {
            None
        };
        if let Some(reviewer) = reviewed.cloned() {
            let initial_fence = self.autonomy_fence(&request.session_id);
            let (sender, receiver) = oneshot::channel();
            let cancellation = Cancellation::default();
            let cancel_task = cancellation.clone();
            let service = self.clone();
            let id = request.id.clone();
            let req = request;
            crate::exec::spawn(async move {
                let invocation_key = format!(
                    "question:{}",
                    id_text(&req.id).to_utf8().unwrap_or_default()
                );
                let outcome = super::reviewer::review_question(
                    &reviewer,
                    &req.session_id,
                    &req,
                    &cancel_task,
                    &invocation_key,
                    auto_answer,
                )
                .await;
                if cancel_task.is_cancelled() || sender.is_canceled() {
                    return;
                }
                let fresh = service.read_autonomy(&req.session_id).await;
                let fresh_autonomy = fresh.as_ref().map(|(_, fresh)| *fresh).unwrap_or_default();
                let unchanged = initial_fence.is_some()
                    && fresh.map(|(fence, _)| fence) == initial_fence
                    && fresh_autonomy.answers == autonomy.answers;
                match outcome {
                    super::reviewer::AnswerOutcome::Answered { value: answers, .. }
                        if unchanged && !invalid_answers(&req, &answers) =>
                    {
                        let published = state::emit::<question::Replied>(
                            &service.0.publish,
                            &question::RepliedData {
                                session_id: req.session_id.clone(),
                                request_id: req.id.clone(),
                                answers: answers.clone(),
                            },
                        )
                        .map_err(Error::Publish);
                        let _ = sender.send(published.map(|()| answers));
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
                            let outcome =
                                defer(&service.0.publish, &reviews, &req, reason, false).await;
                            if auto_answer
                                && unchanged
                                && let Err(Error::Deferred { item_id }) = &outcome
                            {
                                service.0.deferred_attempts.record(item_id);
                            }
                            let _ = sender.send(outcome);
                            return;
                        }
                        if cancel_task.is_cancelled() || sender.is_canceled() {
                            return;
                        }
                        if let Err(error) = service.register_with(
                            req,
                            sender,
                            None,
                            unchanged.then_some(autonomy.answers),
                        ) {
                            tracing::warn!(?error, "failed to register escalated question");
                        }
                    }
                }
            })
            .detach();
            let cancel_service = self.clone();
            return Ok(Admission::Pending(Wait::new(receiver, move || {
                cancellation.cancel();
                cancel_service.cancel(&id);
            })));
        }
        let reviewed = autonomy.can_review_answer().then_some(autonomy.answers);
        if autonomy.deferred
            && let Some(reviews) = self.0.reviews.get().cloned()
        {
            let reason = if invalid && (auto_answer || autonomy.can_review_answer()) {
                session_review::Reason::InvalidRequest
            } else if auto_answer || autonomy.can_review_answer() {
                session_review::Reason::Unavailable
            } else {
                session_review::Reason::Disabled
            };
            let (sender, receiver) = oneshot::channel();
            let publish = self.0.publish.clone();
            crate::exec::spawn(async move {
                let _ = sender.send(defer(&publish, &reviews, &request, reason, false).await);
            })
            .detach();
            return Ok(Admission::Pending(Wait::new(receiver, || {})));
        }
        let (sender, receiver) = oneshot::channel();
        let id = request.id.clone();
        self.register_with(request, sender, None, reviewed)?;
        let service = self.clone();
        Ok(Admission::Pending(Wait::new(receiver, move || {
            service.cancel(&id);
        })))
    }

    fn spending_wait(
        &self,
        request: question::Request,
        approval: Arc<spending::Approval>,
    ) -> Result<Wait<Result<Vec<question::Answer>, Error>>, Error> {
        let (sender, receiver) = oneshot::channel();
        let id = request.id.clone();
        self.register(request, sender, Some(approval.clone()))?;
        let service = self.clone();
        Ok(Wait::new(receiver, move || {
            let mut pending = service
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if pending
                .get(&id)
                .and_then(|item| item.spending.as_ref())
                .is_some_and(|item| Arc::ptr_eq(item, &approval))
            {
                pending.remove(&id);
            }
        }))
    }

    fn register(
        &self,
        request: question::Request,
        sender: oneshot::Sender<Result<Vec<question::Answer>, Error>>,
        spending: Option<Arc<spending::Approval>>,
    ) -> Result<(), Error> {
        self.register_with(request, sender, spending, None)
    }

    fn register_with(
        &self,
        request: question::Request,
        sender: oneshot::Sender<Result<Vec<question::Answer>, Error>>,
        spending: Option<Arc<spending::Approval>>,
        reviewed: Option<autonomy::DecisionMode>,
    ) -> Result<(), Error> {
        let id = request.id.clone();
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if pending.contains_key(&id)
            || spending.as_ref().is_some_and(|approval| {
                pending.values().any(|item| {
                    item.spending
                        .as_ref()
                        .is_some_and(|other| approval.same_operation(other))
                })
            })
        {
            return Err(Error::Duplicate);
        }
        if let Some(approval) = &spending {
            approval.check_registration(&self.0.authority.store)?;
        }
        pending.insert(
            id.clone(),
            Pending {
                spending,
                order: state::next_order(),
                request: request.clone(),
                sender,
                reviewed,
            },
        );
        if let Err(error) = state::emit::<question::Asked>(&self.0.publish, &request) {
            pending.remove(&id);
            return Err(Error::Publish(error));
        }
        Ok(())
    }

    pub fn reply(&self, id: &question::Id, answers: Vec<question::Answer>) -> Result<(), Error> {
        self.settle_blocking(None, id, Some(answers), false)
    }
    pub fn reject(&self, id: &question::Id) -> Result<(), Error> {
        self.settle_blocking(None, id, None, false)
    }
    pub fn settle_for_session(
        &self,
        session: &SessionId,
        id: &question::Id,
        answers: Option<Vec<question::Answer>>,
    ) -> Result<(), Error> {
        self.settle_blocking(Some(session), id, answers, true)
    }
    pub fn settle_delegated_for_session(
        &self,
        session: &SessionId,
        id: &question::Id,
        answers: Option<Vec<question::Answer>>,
    ) -> Result<(), Error> {
        self.settle_blocking(Some(session), id, answers, false)
    }
    /// Settles a Session's question from an async caller; `owner_reply` is
    /// false for a delegated reply. The spending write is awaited, never waited on.
    pub async fn settle_session(
        &self,
        session: &SessionId,
        id: &question::Id,
        answers: Option<Vec<question::Answer>>,
        owner_reply: bool,
    ) -> Result<(), Error> {
        self.settle(
            Some(session),
            id,
            answers,
            owner_reply,
            |receipt| receipt,
            false,
        )
        .await
    }
    fn settle_blocking(
        &self,
        session: Option<&SessionId>,
        id: &question::Id,
        answers: Option<Vec<question::Answer>>,
        owner_reply: bool,
    ) -> Result<(), Error> {
        self.settle(
            session,
            id,
            answers,
            owner_reply,
            |receipt| std::future::ready(receipt.wait()),
            true,
        )
        .now_or_never()
        .expect("blocking settlement completes without suspending")
    }
    async fn settle<F: std::future::Future<Output = Result<(), ycoding_store::Error>>>(
        &self,
        session: Option<&SessionId>,
        id: &question::Id,
        answers: Option<Vec<question::Answer>>,
        owner_reply: bool,
        wait: impl FnOnce(ycoding_store::Receipt<()>) -> F,
        blocking: bool,
    ) -> Result<(), Error> {
        let request_id = id.clone();
        let owner = session.cloned();
        let prepare = move |service: &Self| {
            let id = &request_id;
            let session = owner.as_ref();
            let mut pending = service
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let item = pending
                .get(id)
                .filter(|item| session.is_none_or(|id| &item.request.session_id == id))
                .ok_or(Error::NotFound)?;
            let Some(approval) = item.spending.clone() else {
                let published =
                    emit_settled(&service.0.publish, &item.request, id, answers.as_deref());
                if let Err(error) = published {
                    return Err(Error::Publish(error));
                }
                let item = pending.remove(id).expect("pending question held by lock");
                let _ = item.sender.send(answers.ok_or(Error::Rejected));
                return Ok(None);
            };
            if !owner_reply
                || answers
                    .as_ref()
                    .is_some_and(|answers| !approval.permits(answers))
            {
                return Err(Error::Rejected);
            }
            if answers.is_some() {
                approval.check()?;
            }
            let item = pending.remove(id).expect("pending question held by lock");
            drop(pending);
            let request = item.request.clone();
            let answered = answers.is_some();
            let written = service
                .0
                .authority
                .store
                .submit(move |tx| approval.settle(tx, &request, answered));
            Ok(Some((written, item, answers)))
        };
        let prepared = if blocking {
            prepare(self)?
        } else {
            self.off_reactor(prepare)
                .await
                .map_err(|error| Error::Review(review::Error::Store(error)))??
        };
        let Some((receipt, item, answers)) = prepared else {
            return Ok(());
        };
        let written = match receipt {
            Ok(receipt) => wait(receipt).await,
            Err(error) => Err(error),
        };
        if let Err(error) = written {
            self.0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .entry(id.clone())
                .or_insert(item);
            return Err(Error::Review(review::Error::Store(error)));
        }
        if let Err(error) = emit_settled(&self.0.publish, &item.request, id, answers.as_deref()) {
            tracing::warn!(%error, "Committed payment decision notification failed");
        }
        let _ = item.sender.send(answers.ok_or(Error::Rejected));
        Ok(())
    }
    /// Publishes the Sessions with a pending question whenever the set changes.
    pub fn bind_live(&self, source: activity::Source) {
        self.0.pending.bind(move |pending| {
            source.publish(
                pending
                    .values()
                    .map(|item| item.request.session_id.as_lossless().clone())
                    .collect(),
            )
        });
    }

    pub fn list(&self) -> Vec<question::Request> {
        self.list_ordered()
            .into_iter()
            .map(|(_, request)| request)
            .collect()
    }
    pub fn list_ordered(&self) -> Vec<(u64, question::Request)> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .map(|item| (item.order, item.request.clone()))
            .collect::<Vec<_>>();
        pending.sort_by_key(|(order, _)| *order);
        pending
    }
    pub fn snapshots(&self, session: &SessionId, limit: usize) -> Vec<Snapshot<question::Request>> {
        self.inspection_snapshots(session, limit)
            .into_iter()
            .map(|(snapshot, _)| snapshot)
            .collect()
    }
    pub(crate) fn inspection_snapshots(
        &self,
        session: &SessionId,
        limit: usize,
    ) -> Vec<(Snapshot<question::Request>, bool)> {
        let mut entries = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|item| &item.request.session_id == session)
            .map(|item| (item.order, item.request.clone(), item.spending.is_some()))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(order, _, _)| *order);
        entries
            .into_iter()
            .take(limit)
            .map(|(order, request, spending)| {
                (
                    Snapshot {
                        order,
                        fingerprint: fingerprint(&request),
                        request,
                    },
                    spending,
                )
            })
            .collect()
    }
    pub async fn reconsider(
        &self,
        id: &question::Id,
        input: Reconsider<question::Request>,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let escalate = |reason: &str| Ok(Reconsidered::escalated(fingerprint, reason));
        let (request, order) = {
            let pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(item) = pending
                .get(id)
                .filter(|item| &self::fingerprint(&item.request) == fingerprint)
            else {
                return Ok(Reconsidered::stale(fingerprint));
            };
            if item.spending.is_some() {
                return escalate("explicit-decision:purchase-spend");
            }
            (item.request.clone(), item.order)
        };
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return escalate("native-assessment-in-progress");
        };
        if !(input.gate.validate)(request.clone()).await {
            return escalate("delegation-invalid");
        }
        let owner = request.session_id.clone();
        let Some((fence, effective)) = self
            .off_reactor(move |service| {
                match service.0.authority.session(&owner, None) {
                    Ok(_) => {}
                    Err(state::Error::NotFound(_)) => return Ok(None),
                    Err(state::Error::Store(error)) => return Err(CoordError::Store(error)),
                    Err(error) => return Err(CoordError::refused(format!("{error:?}"))),
                }
                let snapshot = service.0.authority.store.snapshot()?;
                let fence = match autonomy::inherited_in(&snapshot, &owner) {
                    Ok(fence) => fence,
                    Err(autonomy::Error::NotFound(_)) => return Ok(None),
                    Err(autonomy::Error::Store(error)) => return Err(CoordError::Store(error)),
                };
                let effective = autonomy::effective_in(&snapshot, &owner)
                    .map_err(|error| CoordError::refused(error.to_string()))?;
                Ok(Some((fence, effective)))
            })
            .await??
        else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !effective.can_auto_answer() {
            return escalate("explicit-decision:manual-answers");
        }
        let Some(answers) = deterministic_goal_answers(&request) else {
            return escalate(if invalid_for_automatic_answer(&request) {
                "invalid-request"
            } else {
                "refused"
            });
        };
        let current = {
            let pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            pending
                .get(id)
                .filter(|item| {
                    item.order == order && &self::fingerprint(&item.request) == fingerprint
                })
                .map(|item| item.request.clone())
        };
        let Some(current) = current else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.validate)(current).await {
            return escalate("delegation-invalid");
        }
        input.source.reply_source(AUTO_VIA, None)?;
        let current = input.gate.current.clone();
        let mut settled = self
            .off_reactor(move |service| {
                service.settle_automatic(&request, order, &fence, answers, AUTO_VIA, || current())
            })
            .await??;
        if settled.settled {
            settled.source = Some(input.source.reply_source(AUTO_VIA, None)?);
        }
        Ok(settled)
    }

    fn settle_automatic(
        &self,
        request: &question::Request,
        order: u64,
        fence: &autonomy::Snapshot,
        answers: Vec<question::Answer>,
        via: &'static str,
        current: impl FnOnce() -> bool,
    ) -> Result<Reconsidered, CoordError> {
        let id = &request.id;
        let fingerprint = &self::fingerprint(request);
        let escalate = |reason: &str| Ok(Reconsidered::escalated(fingerprint, reason));
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(item) = pending
            .get(id)
            .filter(|item| item.order == order && &self::fingerprint(&item.request) == fingerprint)
        else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if item.spending.is_some() {
            return escalate("explicit-decision:purchase-spend");
        }
        if !current() {
            return escalate("delegation-invalid");
        }
        let snapshot = self.0.authority.store.snapshot()?;
        let current = autonomy::inherited_in(&snapshot, &request.session_id)
            .map_err(|error| CoordError::refused(error.to_string()))?;
        if &current != fence
            && !autonomy::effective_in(&snapshot, &request.session_id)
                .map_err(|error| CoordError::refused(error.to_string()))?
                .can_auto_answer()
        {
            return escalate("stale-assessment");
        }
        if invalid_answers(&item.request, &answers) {
            return escalate("invalid-answer");
        }
        state::emit::<question::Replied>(
            &self.0.publish,
            &question::RepliedData {
                session_id: item.request.session_id.clone(),
                request_id: id.clone(),
                answers: answers.clone(),
            },
        )
        .map_err(CoordError::refused)?;
        let item = pending.remove(id).expect("pending question held by lock");
        let _ = item.sender.send(Ok(answers));
        Ok(Reconsidered::settled(
            fingerprint,
            DecisionOutcome::Allowed,
            via,
        ))
    }
    pub async fn reconsider_goal(
        &self,
        id: &question::Id,
        input: GoalReconsider<question::Request, Vec<question::Answer>>,
    ) -> Result<Reconsidered, CoordError> {
        let request = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .map(|entry| entry.request.clone());
        if let Some(request) = request
            && self
                .read_autonomy(&request.session_id)
                .await
                .is_some_and(|(_, authority)| authority.can_auto_answer())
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
        let (request, order) = {
            let pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(item) = pending
                .get(id)
                .filter(|item| &self::fingerprint(&item.request) == fingerprint)
            else {
                return Ok(Reconsidered::stale(fingerprint));
            };
            if item.spending.is_some() {
                return escalate("explicit-decision:purchase-spend");
            }
            (item.request.clone(), item.order)
        };
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return escalate("native-assessment-in-progress");
        };
        if !(input.gate.validate)(request.clone()).await {
            return escalate("delegation-invalid");
        }
        let owner = request.session_id.clone();
        let key = fingerprint.clone();
        let fence = match self
            .off_reactor(move |service| {
                match service.0.authority.session(&owner, None) {
                    Ok(_) => {}
                    Err(state::Error::NotFound(_)) => return Ok(Err(Reconsidered::stale(&key))),
                    Err(state::Error::Store(error)) => return Err(CoordError::Store(error)),
                    Err(error) => return Err(CoordError::refused(format!("{error:?}"))),
                }

                let snapshot = service.0.authority.store.snapshot()?;
                let fence = autonomy::inherited_in(&snapshot, &owner)
                    .map_err(|error| CoordError::refused(error.to_string()))?;
                if service.reviewer().is_some()
                    && autonomy::effective_in(&snapshot, &owner)
                        .map_err(|error| CoordError::refused(error.to_string()))?
                        .can_auto_answer()
                {
                    return Ok(Err(Reconsidered::escalated(&key, "stale-assessment")));
                }
                Ok(Ok(fence))
            })
            .await??
        {
            Ok(fence) => fence,
            Err(result) => return Ok(result),
        };
        if input
            .confidence
            .is_some_and(|confidence| !confidence.is_finite() || confidence < ANSWER_THRESHOLD)
        {
            return escalate("low_confidence");
        }
        let (answers, via) = match input.answer.clone() {
            Some(answers) => {
                if invalid_answers(&request, &answers) {
                    return escalate("invalid-answer");
                }
                (answers, GOAL_VIA)
            }
            None => match deterministic_goal_answers(&request) {
                Some(answers) => (answers, "auto-answer"),
                None => return escalate("refused"),
            },
        };
        let current = {
            let pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            pending
                .get(id)
                .filter(|item| {
                    item.order == order && &self::fingerprint(&item.request) == fingerprint
                })
                .map(|item| item.request.clone())
        };
        let Some(current) = current else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.validate)(current).await {
            return escalate("delegation-invalid");
        }
        let id = id.clone();
        self.off_reactor(move |service| {
            let id = &id;
            let fingerprint = &input.fingerprint;
            let escalate = |reason: &str| Ok(Reconsidered::escalated(fingerprint, reason));
            let mut pending = service
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(item) = pending.get(id).filter(|item| {
                item.order == order && &self::fingerprint(&item.request) == fingerprint
            }) else {
                return Ok(Reconsidered::stale(fingerprint));
            };
            if !(input.gate.current)() {
                return escalate("delegation-invalid");
            }
            if crate::session::autonomy::inherited_in(
                &service.0.authority.store.snapshot()?,
                &request.session_id,
            )
            .map_err(|error| CoordError::refused(error.to_string()))?
                != fence
            {
                return escalate("stale-assessment");
            }
            let confidence = (via == GOAL_VIA).then_some(input.confidence).flatten();
            let source = input.source.reply_source(via, confidence)?;
            state::emit::<question::Replied>(
                &service.0.publish,
                &question::RepliedData {
                    session_id: item.request.session_id.clone(),
                    request_id: id.clone(),
                    answers: answers.clone(),
                },
            )
            .map_err(CoordError::refused)?;
            let item = pending.remove(id).expect("pending question held by lock");
            let _ = item.sender.send(Ok(answers));
            let mut settled = Reconsidered::settled(fingerprint, DecisionOutcome::Allowed, via);
            settled.confidence = confidence;
            settled.source = Some(source);
            Ok(settled)
        })
        .await?
    }
    pub fn cancel(&self, id: &question::Id) {
        if let Some(item) = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id)
        {
            let _ = item.sender.send(Err(Error::Rejected));
        }
    }
    pub fn has_pending(&self) -> bool {
        !self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty()
    }
    pub fn shutdown(&self) {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for (_, item) in std::mem::take(&mut *pending) {
            let _ = item.sender.send(Err(Error::Rejected));
        }
    }

    pub fn cancel_session(&self, session: &SessionId) {
        for request in self
            .list()
            .into_iter()
            .filter(|request| &request.session_id == session)
        {
            self.cancel(&request.id);
        }
    }
}

pub fn fingerprint(request: &question::Request) -> ycoding_schema::LosslessString {
    let identity = ObjectEncoder::new()
        .field("sessionID", &request.session_id)
        .field("questions", &request.questions)
        .finish();
    crate::session::prompt_cache::sha256(&crate::session::prompt_cache::canonical_json(&identity))
        .into()
}

fn duplicate_labels(question: &question::Info) -> bool {
    question.options.iter().enumerate().any(|(index, option)| {
        question.options[..index]
            .iter()
            .any(|prior| prior.label == option.label)
    })
}

pub(super) fn invalid_answers(request: &question::Request, answers: &[question::Answer]) -> bool {
    answers.len() != request.questions.len()
        || request
            .questions
            .iter()
            .zip(answers)
            .any(|(question, answer)| {
                (question.multiple != Some(true) && answer.len() > 1)
                    || (question.custom == Some(false)
                        && answer.iter().any(|text| {
                            !question.options.iter().any(|option| &option.label == text)
                        }))
                    || answer
                        .iter()
                        .enumerate()
                        .any(|(index, text)| answer.iter().take(index).any(|prior| prior == text))
            })
}

pub fn deterministic_goal_answers(request: &question::Request) -> Option<Vec<question::Answer>> {
    if invalid_for_automatic_answer(request) {
        return None;
    }
    let answers: Vec<_> = request
        .questions
        .iter()
        .map(recommended_answer)
        .collect::<Option<_>>()?;
    (!invalid_answers(request, &answers)).then_some(answers)
}

pub(super) fn recommended_answer(question: &question::Info) -> Option<question::Answer> {
    let marked = question
        .options
        .iter()
        .filter(|option| super::recommended(&option.label))
        .map(|option| option.label.clone())
        .collect::<Vec<_>>();
    (marked.len() == 1).then_some(marked)
}

pub(super) fn invalid_for_automatic_answer(request: &question::Request) -> bool {
    request.questions.is_empty()
        || request.questions.iter().any(|question| {
            duplicate_labels(question)
                || (question.options.is_empty() && question.custom == Some(false))
        })
}

pub(super) fn can_review_deferred(item: &session_review::Item) -> bool {
    item.deferral.reason != session_review::Reason::Restart
        && !matches!(
            item.deferral.origin,
            session_review::Origin::Request { executor: true, .. }
        )
}

#[derive(Default)]
pub(super) struct DeferredAttempts(Mutex<VecDeque<session_review::Id>>);

impl DeferredAttempts {
    pub(super) fn contains(&self, id: &session_review::Id) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(id)
    }

    pub(super) fn record(&self, id: &session_review::Id) {
        const LIMIT: usize = 1024;
        let mut items = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if items.contains(id) {
            return;
        }
        if items.len() == LIMIT {
            items.pop_front();
        }
        items.push_back(id.clone());
    }
}

const AUTO_VIA: &str = "auto-answer";

async fn defer(
    publish: &Publisher,
    reviews: &Reviews,
    request: &question::Request,
    reason: session_review::Reason,
    conversion: bool,
) -> Result<Vec<question::Answer>, Error> {
    let origin = request
        .tool
        .as_ref()
        .and_then(|tool| {
            session_review::Origin::decode(
                &ObjectEncoder::new()
                    .field("messageID", &tool.message_id)
                    .field("callID", &tool.call_id)
                    .finish(),
            )
            .ok()
        })
        .unwrap_or_else(|| super::request_origin(&request.id));
    let item_id = match reviews
        .defer(
            &request.session_id,
            session_review::Kind::Question,
            reason,
            origin,
            session_review::Payload::Question(session_review::QuestionPayload {
                questions: request.questions.clone(),
            }),
            conversion,
        )
        .await
    {
        Ok(item_id) => item_id,
        Err(review::Error::Full { limit, .. }) => return Err(Error::ReviewFull { limit }),
        Err(error) => return Err(Error::Review(error)),
    };
    state::emit::<question::Deferred>(
        publish,
        &question::DeferredData {
            session_id: request.session_id.clone(),
            request_id: request.id.clone(),
            item_id: item_id.clone(),
        },
    )
    .map_err(Error::Publish)?;
    Err(Error::Deferred { item_id })
}

fn emit_settled(
    publish: &Publisher,
    request: &question::Request,
    id: &question::Id,
    answers: Option<&[question::Answer]>,
) -> Result<(), String> {
    match answers {
        Some(answers) => state::emit::<question::Replied>(
            publish,
            &question::RepliedData {
                session_id: request.session_id.clone(),
                request_id: id.clone(),
                answers: answers.to_vec(),
            },
        ),
        None => state::emit::<question::Rejected>(
            publish,
            &question::RejectedData {
                session_id: request.session_id.clone(),
                request_id: id.clone(),
            },
        ),
    }
}
