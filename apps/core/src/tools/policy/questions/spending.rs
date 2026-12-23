//! A native spending producer supplies immutable terms and the effect together.
//! Answers to ordinary Questions never enter this path.
use super::{Cancellation, Error, Questions};
use crate::{
    session::{key, question_settlement},
    tools::policy::permissions::Permissions,
};
use futures_util::FutureExt;
use std::{future::Future, sync::Arc};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, permission, question, session,
};
use ycoding_store::{
    Write,
    resources::{Kv, KvTable},
    session::{Document, Session, SessionTable},
};

pub(crate) const ACTION: &str = "purchase-spend";
const APPROVE: &str = "Approve this payment";

#[derive(Debug, PartialEq)]
pub struct SpendingAction {
    /// Stable across retries of this operation for this Session.
    pub operation: permission::Id,
    pub session: session::Id,
    pub payee: String,
    pub currency: String,
    pub minor_units: u64,
}

#[derive(Clone)]
pub(super) struct LocationPolicy {
    pub permissions: Permissions,
    pub location: ycoding_schema::location::Ref,
}

pub(super) struct Approval {
    action: SpendingAction,
    policy: LocationPolicy,
    project: LosslessString,
    parent: Option<LosslessString>,
    cancellation: Cancellation,
}
impl Approval {
    pub(super) fn same_operation(&self, other: &Self) -> bool {
        self.action.session == other.action.session
            && self.action.operation == other.action.operation
    }
    fn active(&self, row: &Session) -> bool {
        row.time_archived.is_none()
            && row.project_id == self.project
            && row.parent_id == self.parent
            && row.scope.as_str() == Some("bound")
            && row.directory == *self.policy.location.directory.as_lossless()
            && row.workspace_id.as_ref().filter(|id| !id.is_empty())
                == self
                    .policy
                    .location
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless())
    }
    fn key(&self) -> LosslessString {
        let identity = JsonValue::Array(vec![
            self.action.session.encode(),
            self.action.operation.encode(),
        ]);
        format!(
            "spending.settled/{}",
            crate::session::prompt_cache::sha256(&crate::session::prompt_cache::canonical_json(
                &identity
            ))
        )
        .into()
    }
    pub(super) fn check_registration(&self, store: &ycoding_store::Client) -> Result<(), Error> {
        if self.cancellation.is_cancelled() {
            return Err(Error::Rejected);
        }
        let settled = store
            .snapshot()
            .and_then(|snapshot| snapshot.get::<KvTable>(&key(&self.key())))
            .map_err(|err| Error::Review(crate::session::review::Error::Store(err)))?;
        if settled.is_some() {
            return Err(Error::Duplicate);
        }
        Ok(())
    }
    pub(super) fn permits(&self, answers: &[question::Answer]) -> bool {
        matches!(answers, [values] if matches!(values.as_slice(), [value] if value.as_str() == Some(APPROVE)))
    }
    pub(super) fn check(&self) -> Result<(), Error> {
        if self.cancellation.is_cancelled() {
            return Err(Error::Rejected);
        }
        self.policy
            .permissions
            .recheck(
                &permission::Request {
                    id: self.action.operation.clone(),
                    session_id: self.action.session.clone(),
                    action: ACTION.into(),
                    resources: vec![self.action.payee.as_str().into()],
                    save: None,
                    metadata: None,
                    source: None,
                    escalation: None,
                    coordination_escalation: None,
                    root_session_id: None,
                    created: None,
                },
                None,
            )
            .map_err(|_| Error::Rejected)
    }
    pub(super) fn settle(
        &self,
        tx: &mut Write<'_>,
        request: &question::Request,
        answered: bool,
    ) -> Result<(), ycoding_store::Error> {
        let marker = self.key();
        if tx.get::<KvTable>(&key(&marker))?.is_some() {
            return Err(ycoding_store::Error::Rejected(
                "spending operation already settled",
            ));
        }
        if answered && self.cancellation.is_cancelled() {
            return Err(ycoding_store::Error::Rejected(
                "spending invocation cancelled",
            ));
        }
        if answered
            && !tx
                .get::<SessionTable>(&key(request.session_id.as_lossless()))?
                .is_some_and(|row| self.active(&row))
        {
            return Err(ycoding_store::Error::Rejected(
                "spending Session unavailable",
            ));
        }
        question_settlement::append(tx, request, answered)?;
        let now = chrono::Utc::now().timestamp_millis();
        KvTable::put(
            tx,
            &Kv {
                key: marker,
                value: Document::new(request.id.encode())?,
                time_created: now,
                time_updated: now,
            },
        )
    }
}

impl Questions {
    /// Register and bind a native effect before showing its terms. Dropping the
    /// returned future cancels the registration. A committed grant is never replayed.
    pub fn request_spending<F>(
        &self,
        action: SpendingAction,
        cancellation: Cancellation,
        effect: F,
    ) -> Result<
        (
            question::Id,
            impl Future<Output = Result<(), Error>> + use<F>,
        ),
        Error,
    >
    where
        F: FnOnce(&SpendingAction),
    {
        if !action.operation.as_lossless().as_str().is_some_and(|s| {
            s.len() <= 160
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }) || action.minor_units == 0
            || action.currency.len() != 3
            || !action.currency.bytes().all(|c| c.is_ascii_uppercase())
            || action.payee.is_empty()
            || action.payee.len() > 160
            || !action
                .payee
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(Error::Rejected);
        }
        let policy = self.0.spending_policy.clone().ok_or(Error::Rejected)?;
        let snapshot = self
            .0
            .authority
            .store
            .snapshot()
            .map_err(|_| Error::Rejected)?;
        let row = snapshot
            .get::<SessionTable>(&key(action.session.as_lossless()))
            .map_err(|_| Error::Rejected)?
            .ok_or(Error::Rejected)?;
        let approval = Arc::new(Approval {
            action,
            policy,
            project: row.project_id.clone(),
            parent: row.parent_id.clone(),
            cancellation,
        });
        if !approval.active(&row) {
            return Err(Error::Rejected);
        }
        if snapshot
            .get::<KvTable>(&key(&approval.key()))
            .map_err(|_| Error::Rejected)?
            .is_some()
        {
            return Err(Error::Duplicate);
        }
        drop(snapshot);
        approval.check()?;
        let action = &approval.action;
        let id = question::Id::decode(&JsonValue::String(
            crate::platform::identifier("que_")
                .map_err(|_| Error::Rejected)?
                .into(),
        ))
        .map_err(|_| Error::Rejected)?;
        let request = question::Request {
            session_id: action.session.clone(),
            id: id.clone(),
            tool: None,
            questions: vec![question::Info {
                header: "Payment approval".into(),
                question: format!(
                    "Pay {} {} minor units to {} for operation {}?",
                    action.currency,
                    action.minor_units,
                    action.payee,
                    action
                        .operation
                        .as_lossless()
                        .as_str()
                        .ok_or(Error::Rejected)?
                )
                .into(),
                multiple: Some(false),
                custom: Some(false),
                options: vec![question::Option {
                    label: APPROVE.into(),
                    description: "Authorize this payment once".into(),
                }],
            }],
        };
        let wait = self.spending_wait(request, approval.clone())?;
        let client = self.0.authority.store.clone();
        Ok((id, async move {
            let answers = futures_util::select_biased! {
                _ = approval.cancellation.cancelled().fuse() => return Err(Error::Rejected),
                result = wait.fuse() => result.map_err(|_| Error::Rejected)??,
            };
            if !approval.permits(&answers) {
                return Err(Error::Rejected);
            }
            approval.check()?;
            if !client
                .snapshot()
                .and_then(|s| s.get::<SessionTable>(&key(approval.action.session.as_lossless())))
                .map_err(|_| Error::Rejected)?
                .is_some_and(|row| approval.active(&row))
            {
                return Err(Error::Rejected);
            }
            if approval.cancellation.is_cancelled() {
                return Err(Error::Rejected);
            }
            effect(&approval.action);
            Ok(())
        }))
    }
}
