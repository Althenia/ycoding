use super::{Authority, Effect, Publisher, Reviews, SessionAuthority, Wait, decision, state};
use crate::coordination::decisions::{
    Appended, Claim, EscalateRequest, Escalated, Reconsider, Reconsidered, Snapshot, Source,
    append, coordination_decline_feedback, deferred_review, id_text,
};
use crate::coordination::{
    Error as CoordError,
    runtime::{Decision, DecisionOutcome},
};
use crate::session::activity::{self, Tracked};
use crate::session::{
    autonomy::ExecutionMode,
    review::{self, FingerprintInput, GrantKind},
};
use futures_channel::oneshot;
use futures_util::FutureExt as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    guardrail, permission, permission_saved, project_id::ProjectId, session_id::SessionId,
    session_review,
};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart, TableSpec,
    project::{Permission, PermissionTable},
    session::{EventTable, NewEvent},
    tuple_key,
};

const APPROVED: &str = "session.permission.approved.1";

#[derive(Debug)]
pub enum Error {
    Authority(state::Error),
    Store(ycoding_store::Error),
    Publish(String),
    Duplicate,
    NotFound,
    Blocked {
        rules: permission::Ruleset,
        permission: LosslessString,
        resources: Vec<LosslessString>,
        coordinator: bool,
    },
    Declined,
    Corrected(LosslessString),
    Deferred {
        item_id: session_review::Id,
    },
    ReviewFull {
        limit: usize,
    },
    Review(review::Error),
    ReviewUnavailable,
    DeferredReview(Box<DeferredReview>),
}

#[derive(Debug)]
pub struct DeferredReview {
    pub request_id: permission::Id,
    pub session_id: SessionId,
    pub outcome: review::DeferOutcome,
    pub action: LosslessString,
    pub resources: Vec<LosslessString>,
}
impl From<state::Error> for Error {
    fn from(value: state::Error) -> Self {
        Self::Authority(value)
    }
}
impl From<ycoding_store::Error> for Error {
    fn from(value: ycoding_store::Error) -> Self {
        Self::Store(value)
    }
}

#[derive(Clone)]
pub struct SavedPermissions {
    pub store: Client,
}

impl SavedPermissions {
    pub fn list(&self, project: Option<&ProjectId>) -> Result<Vec<permission_saved::Info>, Error> {
        let snapshot = self.store.snapshot()?;
        let mut rows = Vec::new();
        if let Some(project) = project {
            let prefix = tuple_key(&[KeyPart::String(project.as_lossless())]);
            let mut after = None;
            loop {
                let page = snapshot.index_range::<PermissionTable>(
                    "permission_project_action_resource_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Ascending,
                        after: after.as_ref(),
                        limit: 128,
                    },
                )?;
                let done = page.len() < 128;
                after = page.last().map(|entry| entry.cursor.clone());
                rows.extend(page.into_iter().map(|entry| entry.record));
                if done {
                    break;
                }
            }
            rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        } else {
            let mut after = None;
            loop {
                let page = snapshot.scan::<PermissionTable>(
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    128,
                )?;
                let done = page.len() < 128;
                after = page.last().map(PermissionTable::primary_key);
                rows.extend(page);
                if done {
                    break;
                }
            }
        }
        Ok(rows
            .into_iter()
            .map(|row| permission_saved::Info {
                id: permission_saved::Id(row.id),
                project_id: ProjectId::new(row.project_id).expect("unrestricted project ID"),
                action: row.action,
                resource: row.resource,
            })
            .collect())
    }

    pub fn add(
        &self,
        project: &ProjectId,
        action: &LosslessString,
        resources: &[LosslessString],
    ) -> Result<(), Error> {
        if resources.is_empty() {
            return Ok(());
        }
        let project = project.as_lossless().clone();
        let action = action.clone();
        let resources = resources.to_vec();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis() as i64;
        self.store
            .submit(move |tx| {
                for resource in resources {
                    let unique = tuple_key(&[
                        KeyPart::String(&project),
                        KeyPart::String(&action),
                        KeyPart::String(&resource),
                    ]);
                    if !tx
                        .index::<PermissionTable>(
                            "permission_project_action_resource_idx",
                            &unique,
                            None,
                            1,
                        )?
                        .is_empty()
                    {
                        continue;
                    }
                    tx.put::<PermissionTable>(&Permission {
                        id: state::decode_id::<permission::Id>("per_", 0).into_lossless(),
                        project_id: project.clone(),
                        action: action.clone(),
                        resource,
                        time_created: now,
                        time_updated: now,
                    })?;
                }
                Ok(())
            })?
            .wait()?;
        Ok(())
    }

    pub async fn remove(&self, id: &permission_saved::Id) -> Result<(), Error> {
        let key = tuple_key(&[KeyPart::String(&id.0)]);
        self.store
            .submit(move |tx| {
                tx.delete::<PermissionTable>(&key)?;
                Ok(())
            })?
            .await?;
        Ok(())
    }

    fn rules(&self, project: &ProjectId) -> Result<permission::Ruleset, Error> {
        Ok(self
            .list(Some(project))?
            .into_iter()
            .map(|item| permission::Rule {
                action: item.action,
                resource: item.resource,
                effect: permission::Effect("allow".into()),
            })
            .collect())
    }
}

#[derive(Clone)]
struct Request {
    wire: permission::Request,
    provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
}

impl std::ops::Deref for Request {
    type Target = permission::Request;

    fn deref(&self) -> &Self::Target {
        &self.wire
    }
}

struct Pending {
    order: u64,
    request: Request,
    agent: Option<LosslessString>,
    sender: oneshot::Sender<Result<(), Error>>,
    reviewed: bool,
}
type ScopeCheck = Arc<dyn Fn(&SessionId) -> bool + Send + Sync>;

struct Inner {
    authority: Authority,
    saved: SavedPermissions,
    project: ProjectId,
    publish: Publisher,
    pending: Tracked<BTreeMap<permission::Id, Pending>>,
    typed: Mutex<Vec<(SessionId, permission::Rule)>>,
    reconsidering: Arc<Mutex<BTreeSet<permission::Id>>>,
    context: OnceLock<Arc<crate::coordination::decision_context::Service>>,
    reviews: OnceLock<(Reviews, LosslessString)>,
    reviewer: OnceLock<super::reviewer::Reviewer>,
    scope_check: OnceLock<ScopeCheck>,
}

#[derive(Clone)]
pub struct Permissions(Arc<Inner>);
pub struct Admission {
    pub id: permission::Id,
    pub effect: Effect,
    pub wait: Option<Wait<Result<(), Error>>>,
}

impl Permissions {
    pub(crate) fn native_identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(crate) fn reply_native(
        &self,
        id: &permission::Id,
        fingerprint: &str,
        allow: bool,
        gate: &crate::dots::authority::Gate,
    ) -> Result<(), Error> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = pending
            .get(id)
            .filter(|item| crate::dots::authority::fingerprint(&item.request.wire) == fingerprint)
            .ok_or(Error::NotFound)?;
        let service = self.clone();
        let request = item.request.clone();
        let agent = item.agent.clone();
        gate.receipt_checked(
            &self.0.authority.store,
            &item.request.session_id,
            ObjectEncoder::new()
                .field("kind", "permission")
                .field("requestID", id)
                .field("fingerprint", fingerprint)
                .finish(),
            Some(if allow { "once" } else { "reject" }),
            move || {
                if !allow {
                    return Ok(true);
                }
                let authority = service
                    .configured(&request, agent.as_ref())
                    .map_err(|_| "Permission authority is unavailable".to_owned())?;
                Ok(decision(
                    &request.action,
                    &request.resources,
                    &authority.configured,
                    &[],
                ) != Effect::Deny)
            },
        )
        .map_err(|_| Error::NotFound)?;
        let published = state::emit::<permission::Replied>(
            &self.0.publish,
            &permission::RepliedData {
                session_id: item.request.session_id.clone(),
                request_id: id.clone(),
                reply: permission::Reply(if allow { "once" } else { "reject" }.into()),
                root_session_id: item.request.root_session_id.clone(),
            },
        );
        let item = pending.remove(id).expect("pending request held by lock");
        let result = match &published {
            Err(error) => Err(Error::Publish(error.clone())),
            Ok(()) if allow => self.recheck_request(&item.request, item.agent.as_ref()),
            Ok(()) => Err(Error::Declined),
        };
        let _ = item.sender.send(result);
        published.map_err(Error::Publish)
    }
    pub fn new(authority: Authority, project: ProjectId, publish: Publisher) -> Self {
        Self(Arc::new(Inner {
            saved: SavedPermissions {
                store: authority.store.clone(),
            },
            authority,
            project,
            publish,
            pending: Tracked::new(BTreeMap::new()),
            typed: Default::default(),
            reconsidering: Arc::new(Mutex::new(BTreeSet::new())),
            context: OnceLock::new(),
            reviews: OnceLock::new(),
            reviewer: OnceLock::new(),
            scope_check: OnceLock::new(),
        }))
    }

    pub fn with_scope_check(
        self,
        check: impl Fn(&SessionId) -> bool + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        self.0
            .scope_check
            .set(Arc::new(check))
            .map_err(|_| Error::Duplicate)?;
        Ok(self)
    }

    pub fn with_context(
        self,
        context: Arc<crate::coordination::decision_context::Service>,
    ) -> Self {
        let _ = self.0.context.set(context);
        self
    }

    fn workdir(&self) -> LosslessString {
        self.0
            .reviews
            .get()
            .map(|(_, workdir)| workdir.clone())
            .unwrap_or_default()
    }

    pub fn with_reviews(self, reviews: Reviews, workdir: LosslessString) -> Self {
        let _ = self.0.reviews.set((reviews, workdir));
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

    fn autonomy_fence(&self, session: &SessionId) -> Option<crate::session::autonomy::Snapshot> {
        self.0
            .authority
            .store
            .snapshot()
            .ok()
            .and_then(|snapshot| crate::session::autonomy::inherited_in(&snapshot, session).ok())
    }

    pub fn reconcile_autonomy(&self, session: &SessionId) -> Result<(), Error> {
        let effective = self.0.authority.session(session, None)?.autonomy;
        if effective.can_auto_permission() {
            self.reconcile_auto(session)
        } else {
            self.reconcile_review(session, effective);
            Ok(())
        }
    }

    fn reconcile_review(
        &self,
        session: &SessionId,
        effective: crate::session::autonomy::Effective,
    ) {
        if effective.can_review_permission() {
            let Some(reviewer) = self.0.reviewer.get().cloned() else {
                return;
            };
            if compio::runtime::Runtime::try_current().is_none()
                && crate::exec::CorePool::global().is_none()
            {
                return;
            }
            let items = {
                let mut pending = self
                    .0
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                pending
                    .iter_mut()
                    .filter(|(_, item)| &item.request.session_id == session && !item.reviewed)
                    .map(|(id, item)| {
                        item.reviewed = true;
                        (id.clone(), item.request.clone(), item.agent.clone())
                    })
                    .collect::<Vec<_>>()
            };
            for (id, request, agent) in items {
                let service = self.clone();
                let reviewer = reviewer.clone();
                let session = session.clone();
                let rollback_id = id.clone();
                let rollback_session = session.clone();
                let task = async move {
                    let Some(_claim) = Claim::acquire(&service.0.reconsidering, id.clone()) else {
                        return;
                    };
                    let owner = session.clone();
                    let initial_fence = service
                        .off_reactor(move |service| service.autonomy_fence(&owner))
                        .await
                        .ok()
                        .flatten();
                    let invocation_key = format!(
                        "perm-reconcile:{}",
                        id.as_lossless().to_utf8().unwrap_or_default()
                    );
                    let cancellation = crate::tools::code_mode::Cancellation::default();
                    let outcome = super::reviewer::review_permission(
                        &reviewer,
                        &session,
                        &request,
                        &cancellation,
                        &invocation_key,
                    )
                    .await;
                    enum Decision {
                        Done,
                        Deny {
                            event: Result<ycoding_store::session::NewEvent, Error>,
                            item: Option<Box<Pending>>,
                            blocked: Error,
                        },
                        Approve {
                            event: ycoding_store::session::NewEvent,
                        },
                        Escalate {
                            event: Result<ycoding_store::session::NewEvent, Error>,
                        },
                    }
                    let (review_id, review_session) = (id.clone(), session.clone());
                    let Ok(decision) = service
                        .off_reactor(move |service| {
                            let (id, session) = (review_id, review_session);
                            let mut pending = service
                                .0
                                .pending
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            if !pending.contains_key(&id) {
                                Decision::Done
                            } else if let Ok(authority) =
                                service.configured(&request, agent.as_ref())
                                && let Ok(effect) = service.rule_effect(&request, &authority)
                            {
                                if effect == Effect::Deny {
                                    let coordinator =
                                        service.coordinator_denied(&request).unwrap_or(false);
                                    let blocked = Error::Blocked {
                                        rules: authority
                                            .configured
                                            .iter()
                                            .filter(|rule| {
                                                super::wildcard(&request.action, &rule.action)
                                            })
                                            .cloned()
                                            .collect(),
                                        permission: request.action.clone(),
                                        resources: request.resources.clone(),
                                        coordinator,
                                    };
                                    let event = Self::assessed_event(
                                        &request,
                                        Assessment {
                                            outcome: "deny",
                                            via: if coordinator {
                                                "coordination"
                                            } else {
                                                "baseline"
                                            },
                                            reply: Some("reject"),
                                            escalation: None,
                                            coordination: None,
                                        },
                                    );
                                    let item = pending.remove(&id).map(Box::new);
                                    Decision::Deny {
                                        event,
                                        item,
                                        blocked,
                                    }
                                } else {
                                    let unchanged = initial_fence.is_some()
                                        && service.autonomy_fence(&session) == initial_fence
                                        && authority.autonomy.can_review_permission();
                                    match outcome {
                                        super::reviewer::ApprovalOutcome::Approve {
                                            confidence,
                                            grades,
                                        } if unchanged => {
                                            let provenance = guardrail::Escalation {
                                                authority: None,
                                                reason: None,
                                                choice: Some(guardrail::DecisionChoice::Approve),
                                                confidence: Some(confidence),
                                                grades: Some(grades),
                                            };
                                            match Self::assessed_event(
                                                &request,
                                                Assessment {
                                                    outcome: "allow",
                                                    via: super::reviewer::APPROVE_FOR_ME_VIA,
                                                    reply: Some("once"),
                                                    escalation: Some(&provenance),
                                                    coordination: None,
                                                },
                                            ) {
                                                Ok(event) => Decision::Approve { event },
                                                Err(_) => Decision::Done,
                                            }
                                        }
                                        other => {
                                            let escalation = match other {
                                                super::reviewer::ApprovalOutcome::Escalate {
                                                    escalation,
                                                    ..
                                                } => escalation,
                                                super::reviewer::ApprovalOutcome::Approve {
                                                    ..
                                                } => {
                                                    let super::reviewer::ApprovalOutcome::Escalate {
                                                    escalation,
                                                    ..
                                                } = super::reviewer::ApprovalOutcome::unavailable()
                                                else {
                                                    unreachable!()
                                                };
                                                    escalation
                                                }
                                            };
                                            let event = Self::assessed_event(
                                                &request,
                                                Assessment {
                                                    outcome: "escalate",
                                                    via: super::reviewer::APPROVE_FOR_ME_VIA,
                                                    reply: None,
                                                    escalation: Some(&escalation),
                                                    coordination: None,
                                                },
                                            );
                                            Decision::Escalate { event }
                                        }
                                    }
                                }
                            } else {
                                Decision::Done
                            }
                        })
                        .await
                    else {
                        return;
                    };
                    match decision {
                        Decision::Done => (),
                        Decision::Deny {
                            event,
                            item,
                            blocked,
                        } => {
                            if let Ok(event) = event {
                                let _ = service.append_assessed_event(event).await;
                            }
                            let _ = state::emit::<permission::Replied>(
                                &service.0.publish,
                                &permission::RepliedData {
                                    session_id: session.clone(),
                                    request_id: id.clone(),
                                    reply: permission::Reply("reject".into()),
                                    root_session_id: item
                                        .as_ref()
                                        .and_then(|item| item.request.root_session_id.clone()),
                                },
                            );
                            if let Some(item) = item {
                                let _ = item.sender.send(Err(blocked));
                            }
                        }
                        Decision::Approve { event } => {
                            if service.append_assessed_event(event).await.is_err() {
                                return;
                            }
                            let mut pending = service
                                .0
                                .pending
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            if !pending.contains_key(&id) {
                                return;
                            }
                            if state::emit::<permission::Replied>(
                                &service.0.publish,
                                &permission::RepliedData {
                                    session_id: session.clone(),
                                    request_id: id.clone(),
                                    reply: permission::Reply("once".into()),
                                    root_session_id: pending
                                        .get(&id)
                                        .and_then(|item| item.request.root_session_id.clone()),
                                },
                            )
                            .is_err()
                            {
                                return;
                            }
                            if let Some(item) = pending.remove(&id) {
                                let _ = item.sender.send(Ok(()));
                            }
                        }
                        Decision::Escalate { event } => {
                            if let Ok(event) = event {
                                let _ = service.append_assessed_event(event).await;
                            }
                        }
                    }
                };
                match crate::exec::try_spawn(task) {
                    Ok(handle) => handle.detach(),
                    Err(error) => {
                        let mut pending = self
                            .0
                            .pending
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        if let Some(item) = pending.get_mut(&rollback_id) {
                            item.reviewed = false;
                        }
                        tracing::warn!(
                            session_id = rollback_session.as_lossless().to_utf8().unwrap_or_default(),
                            request_id = rollback_id.as_lossless().to_utf8().unwrap_or_default(),
                            error = %error,
                            "permission autonomy review dispatch rejected; reverted reviewed flag"
                        );
                    }
                }
            }
        }
    }

    fn reconcile_auto(&self, session: &SessionId) -> Result<(), Error> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let ids = pending
            .iter()
            .filter(|(_, item)| &item.request.session_id == session)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            let item = pending.get(&id).expect("pending permission held by lock");
            let authority = self.configured(&item.request, item.agent.as_ref())?;
            if !authority.autonomy.can_auto_permission() {
                break;
            }
            let effect = self.rule_effect(&item.request, &authority)?;
            let coordinator = self.coordinator_denied(&item.request)?;
            let denied = effect == Effect::Deny;
            let reply = if denied { "reject" } else { "once" };
            let blocked = denied.then(|| Error::Blocked {
                rules: authority
                    .configured
                    .iter()
                    .filter(|rule| super::wildcard(&item.request.action, &rule.action))
                    .cloned()
                    .collect(),
                permission: item.request.action.clone(),
                resources: item.request.resources.clone(),
                coordinator,
            });
            self.assessed(
                &item.request,
                Assessment {
                    outcome: if denied { "deny" } else { "allow" },
                    via: if coordinator {
                        "coordination"
                    } else if denied {
                        "baseline"
                    } else {
                        "auto-permission"
                    },
                    reply: Some(reply),
                    escalation: None,
                    coordination: None,
                },
            )?;
            state::emit::<permission::Replied>(
                &self.0.publish,
                &permission::RepliedData {
                    session_id: session.clone(),
                    request_id: id.clone(),
                    reply: permission::Reply(reply.into()),
                    root_session_id: item.request.root_session_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
            let item = pending
                .remove(&id)
                .expect("pending permission held by lock");
            let _ = item.sender.send(match blocked {
                Some(error) => Err(error),
                None => Ok(()),
            });
        }
        Ok(())
    }

    pub async fn defer_pending(&self, session: &SessionId) -> Result<usize, Error> {
        let owner = session.clone();
        let effective = self
            .off_reactor(move |service| {
                let effective = service.0.authority.session(&owner, None)?.autonomy;
                if effective.can_auto_permission() {
                    service.reconcile_auto(&owner)?;
                }
                Ok::<_, Error>(effective)
            })
            .await??;
        self.reconcile_review(session, effective);
        let Some((reviews, workdir)) = self.0.reviews.get().cloned() else {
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
                .filter(|(_, item)| &item.request.session_id == session)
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
                fingerprint(&item.request, &workdir),
                session_review::Reason::DeferEntry,
                true,
            )
            .await;
            if matches!(outcome, Err(Error::Deferred { .. })) {
                deferred += 1;
            }
            let _ = item.sender.send(outcome);
        }
        Ok(deferred)
    }

    fn configured(
        &self,
        request: &Request,
        agent: Option<&LosslessString>,
    ) -> Result<SessionAuthority, Error> {
        if self
            .0
            .scope_check
            .get()
            .is_some_and(|check| !check(&request.session_id))
        {
            return Err(Error::Declined);
        }
        let mut authority = self.0.authority.session(&request.session_id, agent)?;
        if request.provider.is_none() {
            authority.configured.extend(self.coordinator_rules(
                &request.session_id,
                &request.action,
                &request.resources,
            )?);
        }
        Ok(authority)
    }

    pub(super) fn recheck(
        &self,
        request: &permission::Request,
        agent: Option<&LosslessString>,
    ) -> Result<(), Error> {
        self.recheck_request(
            &Request {
                wire: request.clone(),
                provider: None,
            },
            agent,
        )
    }

    fn recheck_request(
        &self,
        request: &Request,
        agent: Option<&LosslessString>,
    ) -> Result<(), Error> {
        let authority = self.configured(request, agent)?;
        if self.rule_effect(request, &authority)? == Effect::Deny {
            return Err(Error::Blocked {
                rules: authority
                    .configured
                    .into_iter()
                    .filter(|rule| super::wildcard(&request.action, &rule.action))
                    .collect(),
                permission: request.action.clone(),
                resources: request.resources.clone(),
                coordinator: self.coordinator_denied(request)?,
            });
        }
        Ok(())
    }

    fn coordinator_rules(
        &self,
        session: &SessionId,
        action: &LosslessString,
        resources: &[LosslessString],
    ) -> Result<Vec<permission::Rule>, Error> {
        let snapshot = self.0.authority.store.snapshot()?;
        Ok(
            if crate::coordination::authority::coordinating(&snapshot, session)? {
                crate::coordination::authority::execution_rules(action, resources)
            } else {
                vec![]
            },
        )
    }

    fn coordinator_denied(&self, request: &Request) -> Result<bool, Error> {
        if request.provider.is_some() {
            return Ok(false);
        }
        Ok(decision(
            &request.action,
            &request.resources,
            &self.coordinator_rules(&request.session_id, &request.action, &request.resources)?,
            &[],
        ) == Effect::Deny)
    }

    fn family_rules(
        &self,
        root: &SessionId,
        current_mode: ExecutionMode,
    ) -> Result<permission::Ruleset, Error> {
        let snapshot = self.0.authority.store.snapshot()?;
        let prefix = tuple_key(&[
            KeyPart::String(root.as_lossless()),
            KeyPart::String(&APPROVED.into()),
        ]);
        let mut after = None;
        let mut rules = Vec::new();
        loop {
            let rows = snapshot.index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: 128,
                },
            )?;
            if rows.is_empty() {
                return Ok(rules);
            }
            after = rows.last().map(|row| row.cursor.clone());
            for row in rows {
                let path = JsonPath::default();
                let Ok(object) = ObjectDecoder::new(&row.record.data, &path) else {
                    continue;
                };
                let granted_in = object
                    .optional::<LosslessString>("execution")
                    .ok()
                    .flatten()
                    .as_ref()
                    .and_then(LosslessString::as_str)
                    .and_then(ExecutionMode::parse)
                    .unwrap_or(ExecutionMode::Sandboxed);
                if !current_mode.accepts_grant(granted_in) {
                    continue;
                }
                let Ok(action) = object.field::<LosslessString>("action") else {
                    continue;
                };
                let Ok(resources) = object.field::<Vec<LosslessString>>("resources") else {
                    continue;
                };
                for resource in resources {
                    rules.push(permission::Rule {
                        action: action.clone(),
                        resource,
                        effect: permission::Effect("allow".into()),
                    });
                }
            }
        }
    }

    fn family_grants(&self, authority: &SessionAuthority) -> Result<permission::Ruleset, Error> {
        if authority.unknown_rules {
            return Ok(self
                .0
                .typed
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .iter()
                .filter(|(root, _)| root == &authority.root_session_id)
                .map(|(_, rule)| rule.clone())
                .collect());
        }
        self.family_rules(
            &authority.root_session_id,
            authority.root_autonomy.execution,
        )
    }

    fn remembered_decision(
        &self,
        authority: &SessionAuthority,
        action: &LosslessString,
        resources: &[LosslessString],
    ) -> Result<Effect, Error> {
        let mut saved = if authority.unknown_rules {
            vec![]
        } else {
            self.0.saved.rules(&self.0.project)?
        };
        let family = self.family_grants(authority)?;
        if !matches!(action.as_str(), Some("shell" | "sandbox_escalation")) {
            saved.extend(family);
            return Ok(decision(action, resources, &authority.configured, &saved));
        }
        let grants = family
            .iter()
            .filter(|rule| &rule.action == action)
            .map(|rule| &rule.resource)
            .collect::<BTreeSet<_>>();
        let uncovered = resources
            .iter()
            .filter(|resource| {
                !grants.contains(*resource)
                    && !resource.as_str().is_some_and(|line| {
                        let (_, keys) = super::shell_targets(line);
                        !keys.is_empty() && keys.iter().all(|key| grants.contains(key))
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        Ok(decision(action, &uncovered, &authority.configured, &saved))
    }

    fn approve_family(
        &self,
        root: &SessionId,
        action: &LosslessString,
        resources: &[LosslessString],
        execution: ExecutionMode,
    ) -> Result<(), Error> {
        if resources.is_empty() {
            return Ok(());
        }
        let event = NewEvent {
            id: crate::session::projector::random_event_id()?
                .as_lossless()
                .clone(),
            aggregate_id: root.as_lossless().clone(),
            created: now(),
            type_: APPROVED.into(),
            data: ObjectEncoder::new()
                .field("sessionID", root)
                .field("action", action)
                .field("resources", &resources.to_vec())
                .field("execution", execution.as_str())
                .finish(),
        };
        self.0
            .authority
            .store
            .submit(move |tx| crate::session::projector::append(tx, &event).map(|_| ()))
            .and_then(|receipt| receipt.wait())?;
        Ok(())
    }

    pub fn sandbox_restrictions(
        &self,
        session: &SessionId,
        agent: Option<&LosslessString>,
    ) -> Result<permission::Ruleset, Error> {
        if self
            .0
            .scope_check
            .get()
            .is_some_and(|check| !check(session))
        {
            return Err(Error::Declined);
        }
        Ok(self.0.authority.session(session, agent)?.configured)
    }

    pub fn evaluate_effective(
        &self,
        session: &SessionId,
        agent: Option<&LosslessString>,
        action: &LosslessString,
        resource: &LosslessString,
    ) -> Result<Effect, Error> {
        self.evaluate_launch(session, agent, action, resource, None)
    }

    pub(crate) fn evaluate_launch(
        &self,
        session: &SessionId,
        agent: Option<&LosslessString>,
        action: &LosslessString,
        resource: &LosslessString,
        provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
    ) -> Result<Effect, Error> {
        let authority = self.0.authority.session(session, agent)?;
        if provider.is_none() {
            let coordinator =
                self.coordinator_rules(session, action, std::slice::from_ref(resource))?;
            if decision(action, std::slice::from_ref(resource), &coordinator, &[]) == Effect::Deny {
                return Ok(Effect::Deny);
            }
        }
        if decision(
            action,
            std::slice::from_ref(resource),
            &authority.configured,
            &[],
        ) == Effect::Deny
        {
            return Ok(Effect::Deny);
        }
        self.remembered_decision(&authority, action, std::slice::from_ref(resource))
    }

    pub fn ask(
        &self,
        request: permission::Request,
        agent: Option<LosslessString>,
    ) -> Result<Admission, Error> {
        self.admit(
            Request {
                wire: request,
                provider: None,
            },
            agent,
            true,
            false,
            true,
        )
        .now_or_never()
        .expect("blocking admission settles its store writes without suspending")
    }

    fn rule_effect(
        &self,
        request: &Request,
        authority: &SessionAuthority,
    ) -> Result<Effect, Error> {
        if self.coordinator_denied(request)? {
            return Ok(Effect::Deny);
        }
        if decision(
            &request.action,
            &request.resources,
            &authority.configured,
            &[],
        ) == Effect::Deny
        {
            return Ok(Effect::Deny);
        }
        self.remembered_decision(authority, &request.action, &request.resources)
    }

    /// `blocking` settles store writes with `Receipt::wait` for the synchronous
    /// `ask` entry; async callers pass `false` and never block a compio worker.
    async fn admit(
        &self,
        mut request: Request,
        agent: Option<LosslessString>,
        consume_review: bool,
        deferred: bool,
        blocking: bool,
    ) -> Result<Admission, Error> {
        let rules = |service: &Self, request: &Request, agent: Option<&LosslessString>| {
            let authority = service.configured(request, agent)?;
            let effect = service.rule_effect(request, &authority)?;
            Ok::<_, Error>((authority, effect))
        };
        let (authority, effect) = if blocking {
            rules(self, &request, agent.as_ref())?
        } else {
            let (request, agent) = (request.clone(), agent.clone());
            self.off_reactor(move |service| rules(service, &request, agent.as_ref()))
                .await??
        };
        request.wire.root_session_id = Some(authority.root_session_id.clone());
        request.wire.created = Some(
            ycoding_schema::schema::NonNegativeInt::new(now()).expect("non-negative timestamp"),
        );
        let effect = if effect == Effect::Ask && authority.autonomy.can_auto_permission() {
            self.record_assessment(
                &request,
                Assessment {
                    outcome: "allow",
                    via: "auto-permission",
                    reply: Some("once"),
                    escalation: None,
                    coordination: None,
                },
                blocking,
            )
            .await?;
            Effect::Allow
        } else {
            effect
        };
        let reviews = self.0.reviews.get().cloned();
        let consumed = match &reviews {
            Some((reviews, workdir)) if effect == Effect::Ask && consume_review => {
                let fingerprint = admission_fingerprint(&request, workdir, deferred);
                if blocking {
                    reviews.service.consume_now(
                        &request.session_id,
                        GrantKind::Permission,
                        &fingerprint,
                        now(),
                    )
                } else {
                    reviews
                        .service
                        .consume(
                            &request.session_id,
                            GrantKind::Permission,
                            &fingerprint,
                            now(),
                        )
                        .await
                }
                .map_err(Error::Review)?
            }
            _ => false,
        };
        let effect = if consumed { Effect::Allow } else { effect };
        let id = request.id.clone();
        if effect == Effect::Ask && deferred {
            let (reviews, workdir) = reviews.ok_or(Error::ReviewUnavailable)?;
            return Err(self
                .off_reactor(move |_| defer_explicit(&reviews, &request, &workdir))
                .await?);
        }
        let mut request = request;
        let mut reviewed = false;
        if effect == Effect::Ask && authority.autonomy.can_review_permission() {
            if let Some(reviewer) = self.0.reviewer.get().cloned() {
                if self
                    .0
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .contains_key(&id)
                {
                    return Err(Error::Duplicate);
                }
                let initial_fence = if blocking {
                    self.autonomy_fence(&request.session_id)
                } else {
                    let owner = request.session_id.clone();
                    self.off_reactor(move |service| service.autonomy_fence(&owner))
                        .await?
                };
                let (sender, receiver) = oneshot::channel();
                let cancellation = crate::tools::code_mode::Cancellation::default();
                let cancel_task = cancellation.clone();
                let service = self.clone();
                let req = request.clone();
                let ag = agent.clone();
                crate::exec::spawn(async move {
                    let invocation_key = format!(
                        "perm:{}",
                        req.id.as_lossless().to_utf8().unwrap_or_default()
                    );
                    let outcome = super::reviewer::review_permission(
                        &reviewer,
                        &req.session_id,
                        &req,
                        &cancel_task,
                        &invocation_key,
                    )
                    .await;
                    if cancel_task.is_cancelled() || sender.is_canceled() {
                        return;
                    }
                    let candidate = req.clone();
                    let candidate_agent = ag.clone();
                    let fresh = service
                        .off_reactor(move |service| {
                            let authority =
                                service.configured(&candidate, candidate_agent.as_ref())?;
                            let effect = service.rule_effect(&candidate, &authority)?;
                            let coordinator = effect == Effect::Deny
                                && service.coordinator_denied(&candidate).unwrap_or(false);
                            let unchanged = initial_fence.is_some()
                                && service.autonomy_fence(&candidate.session_id) == initial_fence
                                && authority.autonomy.can_review_permission();
                            Ok::<_, Error>((authority, effect, coordinator, unchanged))
                        })
                        .await;
                    let (fresh_authority, fresh_effect, coordinator, unchanged) = match fresh {
                        Ok(Ok(fresh)) => fresh,
                        Ok(Err(error)) => {
                            let _ = sender.send(Err(error));
                            return;
                        }
                        Err(error) => {
                            let _ = sender.send(Err(error.into()));
                            return;
                        }
                    };
                    if fresh_effect == Effect::Deny {
                        let blocked = Error::Blocked {
                            rules: fresh_authority
                                .configured
                                .iter()
                                .filter(|rule| super::wildcard(&req.action, &rule.action))
                                .cloned()
                                .collect(),
                            permission: req.action.clone(),
                            resources: req.resources.clone(),
                            coordinator,
                        };
                        if let Ok(event) = Self::assessed_event(
                            &req,
                            Assessment {
                                outcome: "deny",
                                via: if coordinator {
                                    "coordination"
                                } else {
                                    "baseline"
                                },
                                reply: Some("reject"),
                                escalation: None,
                                coordination: None,
                            },
                        ) {
                            let _ = service.append_assessed_event(event).await;
                        }
                        let _ = sender.send(Err(blocked));
                        return;
                    }
                    match outcome {
                        super::reviewer::ApprovalOutcome::Approve { confidence, grades }
                            if unchanged =>
                        {
                            let provenance = guardrail::Escalation {
                                authority: None,
                                reason: None,
                                choice: Some(guardrail::DecisionChoice::Approve),
                                confidence: Some(confidence),
                                grades: Some(grades),
                            };
                            let result = match Self::assessed_event(
                                &req,
                                Assessment {
                                    outcome: "allow",
                                    via: super::reviewer::APPROVE_FOR_ME_VIA,
                                    reply: Some("once"),
                                    escalation: Some(&provenance),
                                    coordination: None,
                                },
                            ) {
                                Ok(event) => service.append_assessed_event(event).await,
                                Err(error) => Err(error),
                            };
                            let _ = sender.send(result);
                        }
                        other => {
                            let (reason, escalation) = match other {
                                super::reviewer::ApprovalOutcome::Escalate {
                                    reason,
                                    escalation,
                                } => (reason, escalation),
                                super::reviewer::ApprovalOutcome::Approve { .. } => {
                                    let super::reviewer::ApprovalOutcome::Escalate {
                                        reason,
                                        escalation,
                                    } = super::reviewer::ApprovalOutcome::unavailable()
                                    else {
                                        unreachable!()
                                    };
                                    (reason, escalation)
                                }
                            };
                            if let Ok(event) = Self::assessed_event(
                                &req,
                                Assessment {
                                    outcome: "escalate",
                                    via: super::reviewer::APPROVE_FOR_ME_VIA,
                                    reply: None,
                                    escalation: Some(&escalation),
                                    coordination: None,
                                },
                            ) {
                                let _ = service.append_assessed_event(event).await;
                            }
                            let mut escalated_req = req;
                            escalated_req.wire.escalation = Some(escalation);
                            if fresh_authority.autonomy.deferred
                                && let Some((reviews, workdir)) = service.0.reviews.get().cloned()
                            {
                                let digest = fingerprint(&escalated_req, &workdir);
                                let outcome = defer(
                                    &service.0.publish,
                                    &reviews,
                                    &escalated_req,
                                    digest,
                                    reason,
                                    false,
                                )
                                .await;
                                let _ = sender.send(outcome);
                                return;
                            }
                            let mut pending = service
                                .0
                                .pending
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            if cancel_task.is_cancelled() || sender.is_canceled() {
                                return;
                            }
                            let req_id = escalated_req.id.clone();
                            if pending.contains_key(&req_id) {
                                let _ = sender.send(Err(Error::Duplicate));
                                return;
                            }
                            pending.insert(
                                req_id.clone(),
                                Pending {
                                    order: state::next_order(),
                                    request: escalated_req.clone(),
                                    agent: ag,
                                    sender,
                                    reviewed: true,
                                },
                            );
                            if let Err(error) =
                                state::emit::<permission::Asked>(&service.0.publish, &escalated_req)
                                && let Some(item) = pending.remove(&req_id)
                            {
                                let _ = item.sender.send(Err(Error::Publish(error)));
                            }
                        }
                    }
                })
                .detach();
                let cancel_service = self.clone();
                let cancel_id = id.clone();
                return Ok(Admission {
                    id,
                    effect,
                    wait: Some(Wait::new(receiver, move || {
                        cancellation.cancel();
                        cancel_service.cancel(&cancel_id);
                    })),
                });
            }
            let super::reviewer::ApprovalOutcome::Escalate { escalation, .. } =
                super::reviewer::ApprovalOutcome::unavailable()
            else {
                unreachable!()
            };
            self.record_assessment(
                &request,
                Assessment {
                    outcome: "escalate",
                    via: super::reviewer::APPROVE_FOR_ME_VIA,
                    reply: None,
                    escalation: Some(&escalation),
                    coordination: None,
                },
                blocking,
            )
            .await?;
            request.wire.escalation = Some(escalation);
            reviewed = true;
        }
        if effect == Effect::Ask
            && authority.autonomy.deferred
            && let Some((reviews, workdir)) = reviews
        {
            let (sender, receiver) = oneshot::channel();
            let publish = self.0.publish.clone();
            let digest = fingerprint(&request, &workdir);
            let reason = request
                .escalation
                .as_ref()
                .and_then(|value| value.reason)
                .map_or(session_review::Reason::Disabled, review_reason);
            crate::exec::spawn(async move {
                let outcome = defer(&publish, &reviews, &request, digest, reason, false).await;
                let _ = sender.send(outcome);
            })
            .detach();
            return Ok(Admission {
                id,
                effect,
                wait: Some(Wait::new(receiver, || {})),
            });
        }
        if effect != Effect::Ask {
            return Ok(Admission {
                id,
                effect,
                wait: None,
            });
        }
        let (sender, receiver) = oneshot::channel();
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if pending.contains_key(&id) {
            return Err(Error::Duplicate);
        }
        pending.insert(
            id.clone(),
            Pending {
                order: state::next_order(),
                request: request.clone(),
                agent,
                sender,
                reviewed,
            },
        );
        if let Err(error) = state::emit::<permission::Asked>(&self.0.publish, &request) {
            pending.remove(&id);
            return Err(Error::Publish(error));
        }
        Ok(Admission {
            id,
            effect,
            wait: Some(Wait::new(receiver, || {})),
        })
    }

    pub async fn assert(
        &self,
        request: permission::Request,
        agent: Option<LosslessString>,
    ) -> Result<(), Error> {
        self.assert_with_review(request, agent, true, None).await
    }

    pub async fn assert_deferred(
        &self,
        request: permission::Request,
        agent: Option<LosslessString>,
    ) -> Result<(), Error> {
        self.assert_inner(
            Request {
                wire: request,
                provider: None,
            },
            agent,
            true,
            true,
        )
        .await
    }

    pub(crate) async fn assert_with_review(
        &self,
        request: permission::Request,
        agent: Option<LosslessString>,
        consume_review: bool,
        provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
    ) -> Result<(), Error> {
        self.assert_inner(
            Request {
                wire: request,
                provider,
            },
            agent,
            consume_review,
            false,
        )
        .await
    }

    async fn assert_inner(
        &self,
        request: Request,
        agent: Option<LosslessString>,
        consume_review: bool,
        deferred: bool,
    ) -> Result<(), Error> {
        let action = request.action.clone();
        let resources = request.resources.clone();
        let admission = self
            .admit(
                request.clone(),
                agent.clone(),
                consume_review,
                deferred,
                false,
            )
            .await?;
        if admission.effect == Effect::Deny {
            let (configured, coordinator) = self
                .off_reactor(move |service| {
                    Ok::<_, Error>((
                        service.configured(&request, agent.as_ref())?.configured,
                        service.coordinator_denied(&request)?,
                    ))
                })
                .await??;
            return Err(Error::Blocked {
                rules: configured
                    .into_iter()
                    .filter(|rule| super::wildcard(&action, &rule.action))
                    .collect(),
                permission: action,
                resources,
                coordinator,
            });
        }
        if let Some(wait) = admission.wait {
            let service = self.clone();
            let id = admission.id;
            wait.on_cancel(move || service.cancel(&id))
                .await
                .map_err(|_| Error::Declined)??;
        }
        self.off_reactor(move |service| service.recheck_request(&request, agent.as_ref()))
            .await?
    }

    fn assessed_event(
        request: &permission::Request,
        assessment: Assessment<'_>,
    ) -> Result<ycoding_store::session::NewEvent, Error> {
        let mut data = ObjectEncoder::new()
            .field("sessionID", &request.session_id)
            .field("requestID", &request.id)
            .field("outcome", assessment.outcome)
            .field("via", assessment.via)
            .optional("reply", &assessment.reply.map(LosslessString::from));
        if let Some(escalation) = assessment.escalation {
            data = data
                .optional("authority", &escalation.authority)
                .optional("reason", &escalation.reason)
                .optional("choice", &escalation.choice)
                .optional("confidence", &escalation.confidence)
                .optional("grades", &escalation.grades);
        }
        let source = request
            .source
            .as_ref()
            .and_then(|source| source.assistant())
            .filter(|source| {
                source
                    .message_id
                    .as_lossless()
                    .as_str()
                    .is_some_and(|id| id.starts_with("msg_"))
            });
        let data = data
            .optional(
                "source",
                &source.map(|source| {
                    ObjectEncoder::new()
                        .field("messageID", &source.message_id)
                        .field("callID", &source.call_id)
                        .finish()
                }),
            )
            .optional(
                "actor",
                &assessment
                    .coordination
                    .map(|_| LosslessString::from("coordinator")),
            )
            .optional(
                "coordinatorSessionID",
                &assessment
                    .coordination
                    .map(|source| source.coordinator_session_id.clone()),
            )
            .optional(
                "groupID",
                &assessment
                    .coordination
                    .and_then(|source| source.group_id.clone()),
            )
            .optional(
                "rationale",
                &assessment
                    .coordination
                    .map(|source| source.rationale.clone()),
            )
            .finish();
        Ok(ycoding_store::session::NewEvent {
            id: crate::session::projector::random_event_id()?
                .as_lossless()
                .clone(),
            aggregate_id: request.session_id.as_lossless().clone(),
            created: now(),
            type_: "session.permission.assessed.1".into(),
            data,
        })
    }

    async fn append_assessed_event(
        &self,
        event: ycoding_store::session::NewEvent,
    ) -> Result<(), Error> {
        let receipt = self
            .0
            .authority
            .store
            .submit(move |tx| crate::session::projector::append(tx, &event).map(|_| ()))?;
        receipt.await?;
        Ok(())
    }

    async fn record_assessment(
        &self,
        request: &permission::Request,
        assessment: Assessment<'_>,
        blocking: bool,
    ) -> Result<(), Error> {
        if blocking {
            return self.assessed(request, assessment);
        }
        self.append_assessed_event(Self::assessed_event(request, assessment)?)
            .await
    }

    fn assessed(
        &self,
        request: &permission::Request,
        assessment: Assessment<'_>,
    ) -> Result<(), Error> {
        let event = Self::assessed_event(request, assessment)?;
        self.0
            .authority
            .store
            .submit(move |tx| crate::session::projector::append(tx, &event).map(|_| ()))
            .and_then(|receipt| receipt.wait())?;
        Ok(())
    }

    pub fn reply(
        &self,
        id: &permission::Id,
        reply: permission::Reply,
        message: Option<LosslessString>,
    ) -> Result<(), Error> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = pending.get(id).ok_or(Error::NotFound)?;
        let reject = reply.0.as_str() == Some("reject");
        if !reject {
            self.recheck_request(&item.request, item.agent.as_ref())?;
        }
        let session_id = item.request.session_id.clone();
        state::emit::<permission::Replied>(
            &self.0.publish,
            &permission::RepliedData {
                session_id: session_id.clone(),
                request_id: id.clone(),
                reply: reply.clone(),
                root_session_id: item.request.root_session_id.clone(),
            },
        )
        .map_err(Error::Publish)?;
        let always = reply.0.as_str() == Some("always");
        let saved_any = always
            && item
                .request
                .save
                .as_ref()
                .is_some_and(|save| !save.is_empty());
        if always
            && let Some(save) = &item.request.save
            && !save.is_empty()
        {
            let authority = self.configured(&item.request, item.agent.as_ref())?;
            if authority.unknown_rules {
                self.0
                    .typed
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .extend(save.iter().map(|resource| {
                        (
                            authority.root_session_id.clone(),
                            permission::Rule {
                                action: item.request.action.clone(),
                                resource: resource.clone(),
                                effect: permission::Effect("allow".into()),
                            },
                        )
                    }));
            } else {
                self.approve_family(
                    &authority.root_session_id,
                    &item.request.action,
                    save,
                    authority.root_autonomy.execution,
                )?;
            }
        }
        let item = pending.remove(id).expect("pending request held by lock");
        let result = if reject {
            Err(message
                .filter(|message| !message.is_empty())
                .map_or(Error::Declined, Error::Corrected))
        } else {
            self.recheck_request(&item.request, item.agent.as_ref())
        };
        let _ = item.sender.send(result);
        let approved = &item.request;
        let ids = pending
            .iter()
            .filter_map(|(id, item)| {
                if reject {
                    return (item.request.session_id == session_id).then(|| id.clone());
                }
                if !saved_any
                    || item.request.root_session_id != approved.root_session_id
                    || item.request.action != approved.action
                {
                    return None;
                }
                if matches!(
                    approved.action.as_str(),
                    Some("shell" | "sandbox_escalation")
                ) {
                    let saved = approved.save.as_ref()?;
                    if !item
                        .request
                        .save
                        .as_ref()?
                        .iter()
                        .any(|key| saved.contains(key))
                    {
                        return None;
                    }
                }
                let authority = self.configured(&item.request, item.agent.as_ref()).ok()?;
                (self.rule_effect(&item.request, &authority).ok() == Some(Effect::Allow))
                    .then(|| id.clone())
            })
            .collect::<Vec<_>>();
        for id in ids {
            let item = pending.get(&id).expect("collected pending ID");
            state::emit::<permission::Replied>(
                &self.0.publish,
                &permission::RepliedData {
                    session_id: item.request.session_id.clone(),
                    request_id: id.clone(),
                    reply: permission::Reply(if reject { "reject" } else { "always" }.into()),
                    root_session_id: item.request.root_session_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
            let item = pending.remove(&id).expect("pending request held by lock");
            let result = if reject {
                Err(Error::Declined)
            } else {
                self.recheck_request(&item.request, item.agent.as_ref())
            };
            let _ = item.sender.send(result);
        }
        Ok(())
    }

    pub fn reject(
        &self,
        id: &permission::Id,
        message: Option<LosslessString>,
    ) -> Result<(), Error> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = pending.get(id).ok_or(Error::NotFound)?;
        state::emit::<permission::Replied>(
            &self.0.publish,
            &permission::RepliedData {
                session_id: item.request.session_id.clone(),
                request_id: id.clone(),
                reply: permission::Reply("reject".into()),
                root_session_id: item.request.root_session_id.clone(),
            },
        )
        .map_err(Error::Publish)?;
        let item = pending.remove(id).expect("pending request held by lock");
        let _ = item.sender.send(Err(message
            .filter(|message| !message.is_empty())
            .map_or(Error::Declined, Error::Corrected)));
        Ok(())
    }

    pub fn agent_selected(&self, session: &SessionId, agent: &LosslessString) -> Result<(), Error> {
        let ids = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|(_, item)| {
                &item.request.session_id == session && item.agent.as_ref() != Some(agent)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            let mut pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(item) = pending.get(&id) else {
                continue;
            };
            state::emit::<permission::Replied>(
                &self.0.publish,
                &permission::RepliedData {
                    session_id: item.request.session_id.clone(),
                    request_id: id.clone(),
                    reply: permission::Reply("reject".into()),
                    root_session_id: item.request.root_session_id.clone(),
                },
            )
            .map_err(Error::Publish)?;
            if let Some(item) = pending.remove(&id) {
                let _ = item.sender.send(Err(Error::Declined));
            }
        }
        Ok(())
    }

    fn fingerprint_of(&self, request: &permission::Request) -> LosslessString {
        fingerprint(request, &self.workdir()).as_lossless().clone()
    }
    pub fn snapshot(&self, id: &permission::Id) -> Option<Snapshot<permission::Request>> {
        self.0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .map(|item| Snapshot {
                order: item.order,
                fingerprint: self.fingerprint_of(&item.request),
                request: item.request.wire.clone(),
            })
    }
    pub fn snapshots(
        &self,
        session: &SessionId,
        limit: usize,
    ) -> Vec<Snapshot<permission::Request>> {
        self.snapshots_in(std::slice::from_ref(session), limit)
    }
    pub fn snapshots_in(
        &self,
        sessions: &[SessionId],
        limit: usize,
    ) -> Vec<Snapshot<permission::Request>> {
        let mut snapshots = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|item| sessions.contains(&item.request.session_id))
            .map(|item| Snapshot {
                order: item.order,
                fingerprint: self.fingerprint_of(&item.request),
                request: item.request.wire.clone(),
            })
            .collect::<Vec<_>>();
        snapshots.sort_by_key(|snapshot| snapshot.order);
        snapshots.truncate(limit);
        snapshots
    }
    pub async fn reconsider(
        &self,
        id: &permission::Id,
        input: Reconsider<permission::Request>,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let stale = Reconsidered::stale(fingerprint);
        let (request, agent, order) = {
            let pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(item) = pending
                .get(id)
                .filter(|item| &self.fingerprint_of(&item.request) == fingerprint)
            else {
                return Ok(stale);
            };
            (item.request.clone(), item.agent.clone(), item.order)
        };
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "native-assessment-in-progress",
            ));
        };
        let (candidate, candidate_agent) = (request.clone(), agent.clone());
        let authority = match self
            .off_reactor(move |service| service.configured(&candidate, candidate_agent.as_ref()))
            .await?
        {
            Ok(authority) => authority,
            Err(Error::Authority(state::Error::NotFound(_))) => return Ok(stale),
            Err(error) => return Err(coordination_error(error)),
        };
        if !(input.gate.validate)(request.wire.clone()).await {
            return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
        }
        if input.decision == Some(Decision::Decline) {
            let rationale = input.source.rationale.clone();
            return self
                .settle(id, order, &input, move |_, _, _| {
                    Ok(Verdict::Settle {
                        outcome: DecisionOutcome::Denied,
                        via: "coordination",
                        assessed_via: "coordination",
                        reply: "reject",
                        error: Some(Error::Corrected(coordination_decline_feedback(
                            false, &rationale,
                        ))),
                        provenance: None,
                    })
                })
                .await;
        }
        let auto = authority.autonomy.can_auto_permission();
        let initial = self
            .off_reactor(move |service| service.rule_effect(&request, &authority))
            .await?
            .map_err(coordination_error)?;
        if initial != Effect::Ask {
            return self
                .settle(id, order, &input, |effect, _, _| {
                    Ok(match effect {
                        Effect::Ask => Verdict::Escalate("permission-ask"),
                        Effect::Allow => Verdict::rules(true),
                        Effect::Deny => Verdict::rules(false),
                    })
                })
                .await;
        }
        if input.decision == Some(Decision::Approve) {
            return self
                .settle(id, order, &input, |effect, _, _| {
                    Ok(match effect {
                        Effect::Deny => Verdict::rules(false),
                        Effect::Allow => Verdict::rules(true),
                        Effect::Ask => Verdict::Settle {
                            outcome: DecisionOutcome::Allowed,
                            via: "coordination",
                            assessed_via: "coordination",
                            reply: "once",
                            error: None,
                            provenance: None,
                        },
                    })
                })
                .await;
        }
        if !auto {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "native-assessment-unavailable",
            ));
        }
        self.settle(id, order, &input, move |effect, _, _| {
            Ok(match effect {
                Effect::Deny => Verdict::rules(false),
                Effect::Allow => Verdict::rules(true),
                Effect::Ask => Verdict::Settle {
                    outcome: DecisionOutcome::Allowed,
                    via: "auto-permission",
                    assessed_via: "auto-permission",
                    reply: "once",
                    error: None,
                    provenance: None,
                },
            })
        })
        .await
    }
    async fn settle(
        &self,
        id: &permission::Id,
        order: u64,
        input: &Reconsider<permission::Request>,
        decide: impl FnOnce(
            Effect,
            &permission::Request,
            &SessionAuthority,
        ) -> Result<Verdict, CoordError>
        + Send
        + 'static,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let candidate = self
            .snapshot(id)
            .filter(|snapshot| snapshot.order == order && &snapshot.fingerprint == fingerprint);
        let Some(candidate) = candidate else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.validate)(candidate.request).await {
            return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
        }
        let (request_id, context) = (id.clone(), input.clone());
        let prepared = self
            .off_reactor(move |service| {
                let id = &request_id;
                let input = &context;
                let fingerprint = &input.fingerprint;
                let pending = service
                    .0
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(item) = pending.get(id).filter(|item| {
                    item.order == order && &service.fingerprint_of(&item.request) == fingerprint
                }) else {
                    return Ok(Err(Reconsidered::stale(fingerprint)));
                };
                if !(input.gate.current)() {
                    return Ok(Err(Reconsidered::escalated(
                        fingerprint,
                        "delegation-invalid",
                    )));
                }
                let request = item.request.clone();
                let authority = service
                    .configured(&request, item.agent.as_ref())
                    .map_err(coordination_error)?;
                let effect = service
                    .rule_effect(&request, &authority)
                    .map_err(coordination_error)?;
                let (outcome, via, assessed_via, reply, error, provenance) =
                    match decide(effect, &request, &authority)? {
                        Verdict::Escalate(reason) => {
                            return Ok(Err(Reconsidered::escalated(fingerprint, reason)));
                        }
                        Verdict::Settle {
                            outcome,
                            via,
                            assessed_via,
                            reply,
                            error,
                            provenance,
                        } => (outcome, via, assessed_via, reply, error, provenance),
                    };
                let event = Self::assessed_event(
                    &request,
                    Assessment {
                        outcome: if reply == "once" { "allow" } else { "deny" },
                        via: assessed_via,
                        reply: Some(reply),
                        escalation: provenance.as_ref(),
                        coordination: Some(&input.source),
                    },
                )
                .map_err(coordination_error)?;
                Ok::<_, CoordError>(Ok((request, outcome, via, reply, error, event)))
            })
            .await??;
        let (request, outcome, via, reply, error, event) = match prepared {
            Ok(prepared) => prepared,
            Err(result) => return Ok(result),
        };
        self.append_assessed_event(event)
            .await
            .map_err(coordination_error)?;
        let (id, input) = (id.clone(), input.clone());
        self.off_reactor(move |service| {
            let id = &id;
            let fingerprint = &input.fingerprint;
            let mut pending = service
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !pending.get(id).is_some_and(|item| {
                item.order == order && &service.fingerprint_of(&item.request) == fingerprint
            }) {
                return Ok(Reconsidered::stale(fingerprint));
            }
            if !(input.gate.current)() {
                return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
            }
            state::emit::<permission::Replied>(
                &service.0.publish,
                &permission::RepliedData {
                    session_id: request.session_id.clone(),
                    request_id: id.clone(),
                    reply: permission::Reply(reply.into()),
                    root_session_id: request.root_session_id.clone(),
                },
            )
            .map_err(CoordError::refused)?;
            let item = pending.remove(id).expect("pending request held by lock");
            let result = match error {
                Some(error) => Err(error),
                None => service.recheck_request(&item.request, item.agent.as_ref()),
            };
            let _ = item.sender.send(result);
            Ok(Reconsidered::settled(fingerprint, outcome, via))
        })
        .await?
    }
    pub fn escalate(
        &self,
        id: &permission::Id,
        input: EscalateRequest,
    ) -> Result<Escalated, CoordError> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(item) = pending.get_mut(id) else {
            drop(pending);
            return Ok(self
                .0
                .reviews
                .get()
                .and_then(|(reviews, _)| {
                    deferred_review(reviews, &input.session_id, |payload| match payload {
                        session_review::Payload::Permission(payload)
                            if &payload.request_id == id
                                && payload.fingerprint.as_lossless() == &input.fingerprint =>
                        {
                            Some(payload.coordination_escalation.clone())
                        }
                        _ => None,
                    })
                })
                .unwrap_or_else(Escalated::stale));
        };
        if item.request.session_id != input.session_id
            || self.fingerprint_of(&item.request) != input.fingerprint
            || !(input.current)()
        {
            return Ok(Escalated::stale());
        }
        let appended = append(item.request.coordination_escalation.as_ref(), &input.source);
        let Appended::Added(value) = &appended else {
            return Ok(Escalated::appended(appended));
        };
        let value = value.clone();
        item.request.wire.coordination_escalation = Some(value.clone());
        let request = item.request.clone();
        state::emit::<ycoding_schema::coordination::event::RequestEscalated>(
            &self.0.publish,
            &ycoding_schema::coordination::RequestEscalatedData {
                session_id: request.session_id.clone(),
                root_session_id: None,
                kind: ycoding_schema::coordination::RequestKind::Permission,
                request_id: id_text(id),
                coordination_escalation: value,
            },
        )
        .map_err(CoordError::refused)?;
        if input.handoff {
            self.assessed(
                &request,
                Assessment {
                    outcome: "escalate",
                    via: "coordination",
                    reply: None,
                    escalation: Some(&ycoding_schema::guardrail::Escalation {
                        authority: None,
                        reason: Some(ycoding_schema::guardrail::EscalationReason::Escalated),
                        choice: None,
                        confidence: None,
                        grades: None,
                    }),
                    coordination: Some(&input.source),
                },
            )
            .map_err(coordination_error)?;
        }
        Ok(Escalated::appended(appended))
    }

    /// Publishes the Sessions with a pending request whenever the set changes.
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

    pub fn list(&self) -> Vec<permission::Request> {
        self.list_ordered()
            .into_iter()
            .map(|(_, request)| request)
            .collect()
    }
    pub fn list_ordered(&self) -> Vec<(u64, permission::Request)> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .map(|item| (item.order, item.request.wire.clone()))
            .collect::<Vec<_>>();
        pending.sort_by_key(|(order, _)| *order);
        pending
    }
    pub fn family(&self, session: &SessionId) -> Vec<permission::Request> {
        self.list()
            .into_iter()
            .filter(|request| {
                &request.session_id == session || request.root_session_id.as_ref() == Some(session)
            })
            .collect()
    }
    pub fn for_session(&self, session: &SessionId) -> Vec<permission::Request> {
        self.list()
            .into_iter()
            .filter(|request| &request.session_id == session)
            .collect()
    }
    pub fn get(&self, id: &permission::Id) -> Option<permission::Request> {
        self.0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .map(|item| item.request.wire.clone())
    }
    pub fn cancel(&self, id: &permission::Id) {
        let item = self
            .0
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id);
        if let Some(item) = item {
            let _ = state::emit::<permission::Cancelled>(
                &self.0.publish,
                &permission::CancelledData {
                    session_id: item.request.session_id.clone(),
                    request_id: item.request.id.clone(),
                    root_session_id: item.request.root_session_id.clone(),
                },
            );
            let _ = item.sender.send(Err(Error::Declined));
        }
    }
    pub fn shutdown(&self) {
        let pending = {
            let mut pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *pending)
        };
        for (_, item) in pending {
            let _ = state::emit::<permission::Cancelled>(
                &self.0.publish,
                &permission::CancelledData {
                    session_id: item.request.session_id.clone(),
                    request_id: item.request.id.clone(),
                    root_session_id: item.request.root_session_id.clone(),
                },
            );
            let _ = item.sender.send(Err(Error::Declined));
        }
    }
}

fn fingerprint(
    request: &permission::Request,
    workdir: &LosslessString,
) -> session_review::Fingerprint {
    review::fingerprint(&FingerprintInput {
        action: request.action.clone(),
        resources: request.resources.clone(),
        workdir: workdir.clone(),
        rule_ids: vec![],
        metadata: request.metadata.clone(),
    })
}

fn admission_fingerprint(
    request: &permission::Request,
    workdir: &LosslessString,
    deferred: bool,
) -> session_review::Fingerprint {
    if !deferred {
        return fingerprint(request, workdir);
    }
    review::deferred_fingerprint(&FingerprintInput {
        action: request.action.clone(),
        resources: request.resources.clone(),
        workdir: workdir.clone(),
        rule_ids: vec![],
        metadata: request.metadata.clone(),
    })
}

fn defer_explicit(
    reviews: &Reviews,
    request: &permission::Request,
    workdir: &LosslessString,
) -> Error {
    let outcome = reviews.service.defer_open_now(review::OpenInput {
        session_id: request.session_id.clone(),
        kind: session_review::Kind::Permission,
        reason: request
            .escalation
            .as_ref()
            .and_then(|value| value.reason)
            .map_or(session_review::Reason::Disabled, review_reason),
        choice: request
            .escalation
            .as_ref()
            .and_then(|value| value.choice)
            .map(|value| match value.encode() {
                JsonValue::String(value) => value,
                _ => unreachable!("choice is text"),
            }),
        confidence: request
            .escalation
            .as_ref()
            .and_then(|value| value.confidence),
        grades: request
            .escalation
            .as_ref()
            .and_then(|value| value.grades.clone()),
        origin: session_review::Origin::Request {
            request_id: request.id.as_lossless().clone(),
            executor: true,
        },
        payload: session_review::Payload::Permission(session_review::PermissionPayload {
            action: redacted(&request.action),
            resources: request.resources.iter().map(redacted).collect(),
            save: request.save.clone().filter(|save| !save.is_empty()),
            fingerprint: admission_fingerprint(request, workdir, true),
            fingerprint_version: session_review::FingerprintVersion::V2,
            request_id: request.id.clone(),
            coordination_escalation: crate::process::guardrails::redacted_escalation(
                request.coordination_escalation.as_ref(),
            ),
        }),
        limit: reviews.limit,
        conversion: false,
        created: now(),
    });
    match outcome {
        Ok(outcome) => Error::DeferredReview(Box::new(DeferredReview {
            request_id: request.id.clone(),
            session_id: request.session_id.clone(),
            outcome,
            action: request.action.clone(),
            resources: request.resources.iter().map(redacted).collect(),
        })),
        Err(error) => Error::Review(error),
    }
}

fn redacted(value: &LosslessString) -> LosslessString {
    match crate::process::guardrails::redact_value(&JsonValue::String(value.clone())) {
        JsonValue::String(value) => value,
        _ => unreachable!("redacted text"),
    }
}

async fn defer(
    publish: &Publisher,
    reviews: &Reviews,
    request: &permission::Request,
    fingerprint: session_review::Fingerprint,
    reason: session_review::Reason,
    conversion: bool,
) -> Result<(), Error> {
    let origin = request
        .source
        .as_ref()
        .and_then(|source| source.assistant())
        .and_then(|source| {
            session_review::Origin::decode(
                &ObjectEncoder::new()
                    .field("messageID", &source.message_id)
                    .field("callID", &source.call_id)
                    .finish(),
            )
            .ok()
        })
        .unwrap_or_else(|| super::request_origin(&request.id));
    let item_id = match reviews
        .defer(
            &request.session_id,
            session_review::Kind::Permission,
            reason,
            origin,
            session_review::Payload::Permission(session_review::PermissionPayload {
                action: request.action.clone(),
                resources: request.resources.clone(),
                save: request.save.clone().filter(|save| !save.is_empty()),
                fingerprint,
                fingerprint_version: session_review::FingerprintVersion::V2,
                request_id: request.id.clone(),
                coordination_escalation: crate::process::guardrails::redacted_escalation(
                    request.coordination_escalation.as_ref(),
                ),
            }),
            conversion,
        )
        .await
    {
        Ok(item_id) => item_id,
        Err(review::Error::Full { limit, .. }) => return Err(Error::ReviewFull { limit }),
        Err(error) => return Err(Error::Review(error)),
    };
    state::emit::<permission::Deferred>(
        publish,
        &permission::DeferredData {
            session_id: request.session_id.clone(),
            request_id: request.id.clone(),
            item_id: item_id.clone(),
            root_session_id: request.root_session_id.clone(),
        },
    )
    .map_err(Error::Publish)?;
    Err(Error::Deferred { item_id })
}

enum Verdict {
    Escalate(&'static str),
    Settle {
        outcome: DecisionOutcome,
        via: &'static str,
        assessed_via: &'static str,
        reply: &'static str,
        error: Option<Error>,
        provenance: Option<guardrail::Escalation>,
    },
}

impl Verdict {
    fn rules(allow: bool) -> Self {
        Self::Settle {
            outcome: if allow {
                DecisionOutcome::Allowed
            } else {
                DecisionOutcome::Denied
            },
            via: "permission-rules",
            assessed_via: "coordination",
            reply: if allow { "once" } else { "reject" },
            error: (!allow).then_some(Error::Declined),
            provenance: None,
        }
    }
}

fn coordination_error(error: Error) -> CoordError {
    match error {
        Error::Store(error) => CoordError::Store(error),
        other => CoordError::refused(format!("{other:?}")),
    }
}

struct Assessment<'a> {
    outcome: &'static str,
    via: &'static str,
    reply: Option<&'static str>,
    escalation: Option<&'a ycoding_schema::guardrail::Escalation>,
    coordination: Option<&'a Source>,
}

fn review_reason(reason: ycoding_schema::guardrail::EscalationReason) -> session_review::Reason {
    use ycoding_schema::guardrail::EscalationReason as From;
    match reason {
        From::Unavailable => session_review::Reason::Unavailable,
        From::InvalidRequest => session_review::Reason::InvalidRequest,
        From::ProviderFailed => session_review::Reason::ProviderFailed,
        From::Timeout => session_review::Reason::Timeout,
        From::InputTooLarge => session_review::Reason::InputTooLarge,
        From::InvalidOutput => session_review::Reason::InvalidOutput,
        From::Refused => session_review::Reason::Refused,
        From::TruncatedOutput => session_review::Reason::TruncatedOutput,
        From::UnsupportedOutput => session_review::Reason::UnsupportedOutput,
        From::Escalated => session_review::Reason::Escalated,
        From::LowConfidence => session_review::Reason::LowConfidence,
        From::ConflictingGrades => session_review::Reason::ConflictingGrades,
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as i64
}
