use super::{
    Fallible, GoalDecisions, Kind, Outcome, PAGE, RECEIPT_PREFIX, Requirement, SCAN_PAGES,
    TEXT_LIMIT, readable, trigger::Answered,
};
use crate::{
    process::guardrails::redact_value,
    session::{key, pending::Request, projector, prompt_cache::sha256},
};
use std::ops::Bound;
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, session, session_message,
    session_pending,
};
use ycoding_store::{
    IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{ContextStateTable, Event, EventTable, MessageTable, PendingTable},
    tuple_key,
};

#[derive(Clone, Debug)]
pub(super) struct Reference {
    pub kind: Kind,
    pub session: session::Id,
    pub request: LosslessString,
    pub fingerprint: LosslessString,
    pub action: LosslessString,
    pub source: Option<(LosslessString, LosslessString)>,
}

impl Reference {
    fn is_spending(&self) -> bool {
        self.kind == Kind::Question
            && self.action.as_str() == Some(crate::tools::policy::questions::spending::ACTION)
    }
}

pub(super) struct Record<'a> {
    pub owner: &'a session::Id,
    pub requirement: &'a Requirement,
    pub reference: &'a Reference,
    pub outcome: Outcome,
    pub discriminator: &'a str,
    pub rationale: &'a str,
    pub via: Option<&'a str>,
    pub reason: Option<&'a str>,
}

fn redacted(text: &str) -> String {
    match redact_value(&JsonValue::String(text.into())) {
        JsonValue::String(text) => readable(&text),
        _ => String::new(),
    }
}

fn bounded(text: &str) -> LosslessString {
    LosslessString::from_utf16(text.encode_utf16().take(TEXT_LIMIT).collect())
}

fn label(reference: &Reference) -> String {
    let name = match reference.kind {
        Kind::Guardrail => "guardrail review",
        Kind::ChildQuestion => "child question",
        other => other.as_str(),
    };
    let action = if matches!(reference.kind, Kind::Permission | Kind::Guardrail) {
        format!(" ({})", redacted(&readable(&reference.action)))
    } else {
        String::new()
    };
    format!("{name} {}{action}", readable(&reference.request))
}

fn receipt_text(
    reference: &Reference,
    outcome: Outcome,
    via: Option<&str>,
    reason: Option<&str>,
) -> LosslessString {
    let subject = label(reference);
    let text = match outcome {
        Outcome::Waiting => format!(
            "Pending {subject} is still waiting ({}); the goal loop did not settle it. This record authorizes nothing.",
            reason.unwrap_or("unspecified")
        ),
        Outcome::Settled => {
            let settled_by = if via == Some("goal") {
                "by the Goal agent under the active goal from bounded task context; this automatic answer is never a human reply".to_owned()
            } else {
                format!("by the native {} path", via.unwrap_or("coordination"))
            };
            format!(
                "Pending {subject} was settled ({}) {settled_by}; the waiting call received that result. This record authorizes nothing.",
                reason.unwrap_or("unspecified")
            )
        }
        Outcome::Resumed => format!(
            "Pending {subject} was settled or answered natively. This record authorizes nothing."
        ),
    };
    bounded(&redacted(&text))
}

fn path<'a>(value: &'a JsonValue, names: &[&str]) -> Option<&'a JsonValue> {
    names.iter().try_fold(value, |value, name| match value {
        JsonValue::Object(object) => object.get(&(*name).into()),
        _ => None,
    })
}

fn string<'a>(value: &'a JsonValue, names: &[&str]) -> Option<&'a LosslessString> {
    match path(value, names)? {
        JsonValue::String(text) => Some(text),
        _ => None,
    }
}

fn parse(data: &JsonValue, goal_digest: &str) -> Option<(LosslessString, Reference)> {
    let input_id = string(data, &["inputID"])?;
    if string(data, &["input", "type"])?.as_str() != Some("synthetic") {
        return None;
    }
    let receipt = path(data, &["input", "data", "metadata", "goalDecision"])?;
    if string(receipt, &["outcome"])?.as_str() != Some("waiting")
        || string(receipt, &["requirement", "goalDigest"])?.as_str() != Some(goal_digest)
    {
        return None;
    }
    let kind = Kind::parse(string(receipt, &["candidate", "kind"])?.as_str()?)?;
    Some((
        input_id.clone(),
        Reference {
            kind,
            session: session::Id::new(string(receipt, &["candidate", "sessionID"])?.clone())
                .ok()?,
            request: string(receipt, &["candidate", "requestID"])?.clone(),
            fingerprint: string(receipt, &["candidate", "fingerprint"])?.clone(),
            action: string(receipt, &["candidate", "action"])
                .cloned()
                .unwrap_or_else(|| kind.as_str().into()),
            source: string(receipt, &["source", "messageID"])
                .zip(string(receipt, &["source", "callID"]))
                .map(|(message, call)| (message.clone(), call.clone())),
        },
    ))
}

impl GoalDecisions {
    pub(super) fn receipt_id(
        &self,
        owner: &session::Id,
        reference: &Reference,
        outcome: Outcome,
        discriminator: &str,
    ) -> Option<session_message::Id> {
        let digest = sha256(
            &[
                readable(owner.as_lossless()),
                reference.kind.as_str().to_owned(),
                readable(&reference.request),
                readable(&reference.fingerprint),
                outcome.as_str().to_owned(),
                discriminator.to_owned(),
            ]
            .join("\0"),
        );
        session_message::Id::new(format!("{RECEIPT_PREFIX}{}", &digest[..24])).ok()
    }

    fn scan(
        &self,
        snapshot: &Snapshot,
        owner: &session::Id,
        event_type: &str,
        exact: bool,
        mut visit: impl FnMut(&Event) -> bool,
    ) -> Fallible<bool> {
        let kind = LosslessString::from(event_type);
        let prefix = tuple_key(&[KeyPart::String(owner.as_lossless()), KeyPart::String(&kind)]);
        let mut after = None;
        for _ in 0..if exact { usize::MAX } else { SCAN_PAGES } {
            let page = snapshot.index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let Some(last) = page.last() else {
                return Ok(true);
            };
            after = Some(last.cursor.clone());
            for entry in &page {
                if !visit(&entry.record) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn reverted_after(&self, snapshot: &Snapshot, owner: &session::Id, seq: i64) -> Fallible<bool> {
        let kind = LosslessString::from("session.revert.committed.1");
        let prefix = tuple_key(&[KeyPart::String(owner.as_lossless()), KeyPart::String(&kind)]);
        let lower = tuple_key(&[
            KeyPart::String(owner.as_lossless()),
            KeyPart::String(&kind),
            KeyPart::I64(seq),
        ]);
        Ok(!snapshot
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Excluded(lower.as_slice()),
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .is_empty())
    }

    pub(super) fn receipt_exists(
        &self,
        owner: &session::Id,
        id: &session_message::Id,
    ) -> Fallible<bool> {
        self.receipt_in(&self.0.client.snapshot()?, owner, id, false)
    }
    fn receipt_in(
        &self,
        snapshot: &Snapshot,
        owner: &session::Id,
        id: &session_message::Id,
        exact: bool,
    ) -> Fallible<bool> {
        let row = key(id.as_lossless());
        if snapshot
            .get::<PendingTable>(&row)?
            .is_some_and(|pending| &pending.session_id == owner.as_lossless())
            || snapshot
                .get::<MessageTable>(&row)?
                .is_some_and(|message| &message.session_id == owner.as_lossless())
        {
            return Ok(true);
        }
        if !snapshot
            .get::<ContextStateTable>(&key(owner.as_lossless()))?
            .is_some_and(|state| state.covered_through_seq.is_some())
        {
            return Ok(false);
        }
        let mut promoted = None;
        let reliable = self.scan(
            snapshot,
            owner,
            "session.input.promoted.1",
            exact,
            |event| {
                if string(&event.data, &["inputID"]) == Some(id.as_lossless()) {
                    promoted = Some(event.seq);
                    return false;
                }
                true
            },
        )?;
        let Some(seq) = promoted else {
            return Ok(!reliable);
        };
        if self.reverted_after(snapshot, owner, seq)? {
            return Ok(false);
        }
        let mut admitted = false;
        let complete = self.scan(
            snapshot,
            owner,
            "session.input.admitted.1",
            exact,
            |event| {
                if string(&event.data, &["inputID"]) == Some(id.as_lossless()) {
                    admitted = true;
                    return false;
                }
                true
            },
        )?;
        Ok(admitted || !complete)
    }

    pub(super) async fn record(&self, input: Record<'_>) -> bool {
        self.record_checked(input).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "Goal decision receipt admission failed");
            false
        })
    }

    pub(super) async fn record_checked(&self, input: Record<'_>) -> Fallible<bool> {
        let id = self
            .receipt_id(
                input.owner,
                input.reference,
                input.outcome,
                input.discriminator,
            )
            .ok_or(ycoding_store::Error::Rejected(
                "invalid goal receipt identifier",
            ))?;
        if self.receipt_in(
            &self.0.client.snapshot()?,
            input.owner,
            &id,
            input.reference.is_spending() && input.outcome == Outcome::Resumed,
        )? {
            return Ok(false);
        }
        let reference = input.reference;
        let candidate = ObjectEncoder::new()
            .field("kind", reference.kind.as_str())
            .optional(
                "action",
                &(reference.is_spending()).then_some(reference.action.clone()),
            )
            .field("sessionID", &reference.session)
            .field("requestID", &reference.request)
            .field("fingerprint", &reference.fingerprint)
            .finish();
        let requirement = ObjectEncoder::new()
            .field("goalDigest", input.requirement.goal_digest.as_str())
            .field("iteration", &(input.requirement.iteration as f64))
            .field("revision", &(input.requirement.revision as f64))
            .finish();
        let source = reference.source.as_ref().map(|(message, call)| {
            ObjectEncoder::new()
                .field("messageID", message)
                .field("callID", call)
                .finish()
        });
        let receipt = ObjectEncoder::new()
            .field("outcome", input.outcome.as_str())
            .optional("via", &input.via.map(LosslessString::from))
            .optional("reason", &input.reason.map(LosslessString::from))
            .field("rationale", input.rationale)
            .field("requirement", &requirement)
            .field("candidate", &candidate)
            .optional("source", &source)
            .finish();
        let text = receipt_text(reference, input.outcome, input.via, input.reason);
        let message = session_pending::Message::decode(
            &ObjectEncoder::new()
                .field("type", "synthetic")
                .field(
                    "data",
                    &ObjectEncoder::new()
                        .field("text", &text)
                        .field("description", "Goal · decision")
                        .field(
                            "metadata",
                            &ObjectEncoder::new()
                                .field("goalDecision", &receipt)
                                .finish(),
                        )
                        .finish(),
                )
                .field("delivery", "steer")
                .finish(),
        );
        let message = message.map_err(projector::record_error)?;
        let event_id = projector::random_event_id()?;
        let admission = (reference.is_spending() && input.outcome == Outcome::Resumed).then(|| {
            crate::session::pending::CheckedAdmission::GoalDecision(super::family::active_owner(
                input.owner.clone(),
                reference.session.clone(),
                input.requirement.clone(),
            ))
        });
        match self
            .0
            .sessions
            .admit_input_checked(
                Request {
                    id,
                    session_id: input.owner.clone(),
                    input: message,
                    event_id,
                    created: self.now(),
                },
                None,
                admission,
            )
            .await
        {
            Ok(admitted) => Ok(admitted.fresh),
            Err(ycoding_store::Error::Domain {
                kind: "input_identity",
                ..
            }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(super) fn pending_resume(
        &self,
        owner: &session::Id,
        reference: &Reference,
        requirement: &Requirement,
    ) -> Fallible<bool> {
        let Some(id) = self.receipt_id(owner, reference, Outcome::Resumed, "") else {
            return Ok(false);
        };
        let Some(row) = self
            .0
            .client
            .snapshot()?
            .get::<PendingTable>(&key(id.as_lossless()))?
        else {
            return Ok(false);
        };
        let Some(data) = path(&row.data, &["metadata", "goalDecision"]) else {
            return Ok(false);
        };
        Ok(&row.session_id == owner.as_lossless()
            && row.type_.as_str() == Some("synthetic")
            && string(data, &["outcome"]).and_then(LosslessString::as_str) == Some("resumed")
            && string(data, &["requirement", "goalDigest"]).and_then(LosslessString::as_str)
                == Some(&requirement.goal_digest)
            && string(data, &["candidate", "kind"]).and_then(LosslessString::as_str)
                == Some(reference.kind.as_str())
            && string(data, &["candidate", "sessionID"]) == Some(reference.session.as_lossless())
            && string(data, &["candidate", "requestID"]) == Some(&reference.request)
            && string(data, &["candidate", "fingerprint"]) == Some(&reference.fingerprint))
    }

    pub(super) fn waiting_for(
        &self,
        owner: &session::Id,
        answered: &Answered,
        goal_digest: &str,
    ) -> Fallible<Vec<Reference>> {
        let snapshot = self.0.client.snapshot()?;
        let mut live = std::collections::BTreeMap::new();
        let kind = "session.input.admitted.1".into();
        let prefix = tuple_key(&[KeyPart::String(owner.as_lossless()), KeyPart::String(&kind)]);
        let mut after = None;
        let exact = answered.fingerprint.is_some();
        for _ in 0..if exact { usize::MAX } else { SCAN_PAGES } {
            let page = snapshot.index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let Some(last) = page.last() else { break };
            after = Some(last.cursor.clone());
            for entry in &page {
                let Some((input_id, reference)) = parse(&entry.record.data, goal_digest) else {
                    continue;
                };
                if !readable(&input_id).starts_with(RECEIPT_PREFIX)
                    || reference.kind != answered.kind
                    || reference.session != answered.session
                    || reference.request != answered.request
                    || (reference.is_spending() && answered.fingerprint.is_none())
                    || answered
                        .fingerprint
                        .as_ref()
                        .is_some_and(|fp| fp != &reference.fingerprint)
                    || live.contains_key(&reference.fingerprint)
                {
                    continue;
                }
                if let Ok(id) = session_message::Id::new(input_id)
                    && self.receipt_in(&snapshot, owner, &id, exact)?
                {
                    if answered.fingerprint.is_some() {
                        return Ok(vec![reference]);
                    }
                    live.insert(reference.fingerprint.clone(), reference);
                }
            }
        }
        Ok(live.into_values().collect())
    }
}
