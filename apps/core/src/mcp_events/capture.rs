use super::{EventInput, Service, storage, unavailable};
use std::ops::Bound;

pub const TYPES: &[&str] = &[
    "guardrail.asked",
    "guardrail.replied",
    "guardrail.deferred",
    "guardrail.decided",
    "guardrail.cancelled",
    "permission.asked",
    "permission.replied",
    "permission.deferred",
    "permission.cancelled",
    "question.asked",
    "question.replied",
    "question.rejected",
    "question.timed_out",
    "question.deferred",
    "form.created",
    "form.replied",
    "form.cancelled",
    "form.timed_out",
    "form.deferred",
    "session.guardrail.escalated.1",
    "session.guardrail.decided.1",
    "session.guardrail.approved.1",
    "session.guardrail.approved.2",
    "session.permission.approved.1",
    "session.guardrail.dismissed.1",
    "session.review.deferred.1",
    "session.review.decided.1",
    "session.review.withdrawn.1",
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.interrupted.1",
    "session.execution.failed.1",
    "session.work.completed.1",
    "session.task.updated.1",
];
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString,
    mcp_events::{Failure, Name, State},
};
use ycoding_store::{
    IndexOrder, IndexQuery, KeyPart, TableSpec,
    mcp_events::{Outbox, OutboxTable, SubscriptionTable},
    session::SessionTable,
    tuple_key,
};

pub struct Notification {
    pub name: Name,
    pub session_id: LosslessString,
    pub state: State,
    pub source_id: LosslessString,
    pub request_id: Option<LosslessString>,
    pub item_id: Option<LosslessString>,
    pub task_id: Option<LosslessString>,
    pub category: Option<LosslessString>,
    pub reason: Option<LosslessString>,
}

pub fn identifier(value: Option<&JsonValue>, category: bool) -> Option<LosslessString> {
    let JsonValue::String(value) = value? else {
        return None;
    };
    let text = value.as_str()?;
    let max = if category { 64 } else { 128 };
    (!text.is_empty()
        && text.len() <= max
        && text.bytes().enumerate().all(|(at, byte)| {
            if category {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || (at > 0 && matches!(byte, b'.' | b'_' | b'-'))
            } else {
                byte.is_ascii_alphanumeric() || (at > 0 && matches!(byte, b'_' | b'-'))
            }
        }))
    .then(|| value.clone())
}

fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(value) => value.get(&key.into()),
        _ => None,
    }
}
fn text(value: Option<&JsonValue>) -> Option<&str> {
    match value? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

pub fn map_event(input: &EventInput) -> Option<Notification> {
    let kind = input.event_type.as_str()?;
    let kind = kind.strip_suffix(".1").unwrap_or(kind);
    let data = &input.data;
    let sid = identifier(get(data, "sessionID"), false);
    let mut result = Notification {
        name: Name::Progress,
        session_id: sid.unwrap_or_default(),
        state: State::Running,
        source_id: identifier(Some(&input.id.encode()), false)?,
        request_id: None,
        item_id: None,
        task_id: None,
        category: None,
        reason: None,
    };
    match kind {
        "guardrail.asked" | "permission.asked" | "question.asked" => {
            result.name = match kind {
                "guardrail.asked" => Name::GuardrailChanged,
                "permission.asked" => Name::PermissionChanged,
                _ => Name::QuestionChanged,
            };
            result.state = State::Pending;
            result.request_id = identifier(get(data, "id"), false);
            if kind == "permission.asked" {
                result.category = identifier(get(data, "action"), true);
            }
        }
        "guardrail.replied"
        | "guardrail.cancelled"
        | "permission.replied"
        | "permission.cancelled"
        | "question.replied"
        | "question.rejected"
        | "question.timed_out" => {
            result.name = if kind.starts_with("guardrail.") {
                Name::GuardrailChanged
            } else if kind.starts_with("permission.") {
                Name::PermissionChanged
            } else {
                Name::QuestionChanged
            };
            result.request_id = identifier(get(data, "requestID"), false);
            result.state = if matches!(
                kind,
                "guardrail.cancelled"
                    | "permission.cancelled"
                    | "question.rejected"
                    | "question.timed_out"
            ) {
                State::Cancelled
            } else {
                State::Resolved
            };
            result.reason = match kind {
                "guardrail.cancelled" | "permission.cancelled" => {
                    identifier(get(data, "reason"), true)
                }
                "question.rejected" => Some("rejected".into()),
                "question.timed_out" => Some("timed_out".into()),
                "question.replied" => None,
                _ => identifier(get(data, "reply"), true),
            };
        }
        "guardrail.deferred" | "permission.deferred" | "question.deferred" => {
            result.name = match kind {
                "guardrail.deferred" => Name::GuardrailChanged,
                "permission.deferred" => Name::PermissionChanged,
                _ => Name::QuestionChanged,
            };
            result.state = State::Deferred;
            result.request_id = identifier(get(data, "requestID"), false);
            result.item_id = identifier(get(data, "itemID"), false);
        }
        "guardrail.decided" => {
            result.name = Name::GuardrailChanged;
            result.state = if text(get(data, "decision")) == Some("ask") {
                State::Pending
            } else {
                State::Resolved
            };
            result.reason = identifier(get(data, "decision"), true);
        }
        "form.created" => {
            let form = get(data, "form")?;
            result.name = Name::FormChanged;
            result.state = State::Pending;
            result.session_id = identifier(get(form, "sessionID"), false)?;
            result.request_id = identifier(get(form, "id"), false);
        }
        "form.replied" | "form.cancelled" | "form.timed_out" | "form.deferred" => {
            result.name = Name::FormChanged;
            result.state = match kind {
                "form.replied" => State::Resolved,
                "form.deferred" => State::Deferred,
                _ => State::Cancelled,
            };
            result.request_id = identifier(get(data, "id"), false);
            result.item_id = identifier(get(data, "itemID"), false);
            if kind == "form.timed_out" {
                result.reason = Some("timed_out".into());
            }
        }
        "session.guardrail.escalated"
        | "session.guardrail.decided"
        | "session.guardrail.approved"
        | "session.guardrail.approved.2"
        | "session.guardrail.dismissed" => {
            result.name = Name::GuardrailChanged;
            result.state = if kind == "session.guardrail.escalated" {
                State::Pending
            } else {
                State::Resolved
            };
            result.request_id = identifier(get(data, "requestID"), false);
            if matches!(
                kind,
                "session.guardrail.decided" | "session.guardrail.dismissed"
            ) && let Some(sid) = identifier(get(data, "reviewSessionID"), false)
            {
                result.session_id = sid;
            }
            result.reason = match kind {
                "session.guardrail.approved" | "session.guardrail.approved.2" => {
                    Some("approved".into())
                }
                "session.guardrail.dismissed" => Some("dismissed".into()),
                _ => identifier(get(data, "reply"), true),
            };
            if kind == "session.guardrail.dismissed" {
                result.category = identifier(get(data, "ruleID"), true);
            }
        }
        "session.review.deferred" | "session.review.decided" | "session.review.withdrawn" => {
            let payload = get(data, "payload");
            let origin = get(data, "origin");
            let review_kind = text(get(data, "kind"));
            result.name = if text(payload.and_then(|value| get(value, "type"))) == Some("form") {
                Name::FormChanged
            } else {
                match review_kind? {
                    "guardrail" => Name::GuardrailChanged,
                    "permission" => Name::PermissionChanged,
                    "question" | "subagent_question" | "recovery" => Name::QuestionChanged,
                    "form" => Name::FormChanged,
                    _ => return None,
                }
            };
            if review_kind == Some("recovery") {
                result.category = Some("recovery".into());
            }
            result.state = match kind {
                "session.review.deferred" => State::Deferred,
                "session.review.decided" => State::Resolved,
                _ => State::Cancelled,
            };
            result.item_id = identifier(get(data, "itemID"), false);
            result.request_id =
                identifier(payload.and_then(|value| get(value, "requestID")), false)
                    .or_else(|| identifier(origin.and_then(|value| get(value, "requestID")), false))
                    .or_else(|| {
                        identifier(origin.and_then(|value| get(value, "questionID")), false)
                    });
            result.reason = match kind {
                "session.review.deferred" | "session.review.withdrawn" => {
                    identifier(get(data, "reason"), true)
                }
                _ => identifier(
                    get(data, "decision").and_then(|value| get(value, "reply")),
                    true,
                )
                .or_else(|| {
                    identifier(
                        get(data, "decision").and_then(|value| get(value, "choice")),
                        true,
                    )
                }),
            };
        }
        "session.execution.started" => {}
        "session.execution.succeeded" => result.state = State::Completed,
        "session.execution.interrupted" => {
            result.state = State::Interrupted;
            result.reason = identifier(get(data, "reason"), true);
        }
        "session.execution.failed" => {
            result.name = Name::Error;
            result.state = State::Failed;
            result.category = identifier(
                get(data, "error").and_then(|value| get(value, "type")),
                true,
            );
        }
        "session.work.completed" => {
            result.name = Name::Completed;
            result.state = State::Completed;
        }
        "session.task.updated" => {
            let change = get(data, "change")?;
            result.task_id = Some(result.session_id.clone());
            match text(get(change, "type"))? {
                "launched" | "started" | "backgrounded" | "resumed" => {}
                "completed" => result.state = State::Completed,
                "cancelled" => result.state = State::Cancelled,
                "lost" => {
                    result.state = State::Cancelled;
                    result.reason = Some("lost".into());
                }
                "failed" => {
                    result.name = Name::Error;
                    result.state = State::Failed;
                }
                "question_asked" => {
                    let question = get(change, "question");
                    result.name = Name::QuestionChanged;
                    result.state = if question.and_then(|value| get(value, "deferred"))
                        == Some(&JsonValue::Bool(true))
                    {
                        State::Deferred
                    } else {
                        State::Pending
                    };
                    result.request_id =
                        identifier(question.and_then(|value| get(value, "id")), false);
                }
                "question_answered" => {
                    result.name = Name::QuestionChanged;
                    result.state = State::Resolved;
                    result.request_id = identifier(
                        get(change, "answer").and_then(|value| get(value, "questionID")),
                        false,
                    );
                }
                "question_timed_out" => {
                    result.name = Name::QuestionChanged;
                    result.state = State::Cancelled;
                    result.request_id = identifier(get(change, "questionID"), false);
                    result.reason = Some("timed_out".into());
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    if !result.session_id.as_str()?.starts_with("ses") {
        return None;
    }
    result.source_id = result
        .request_id
        .clone()
        .or_else(|| result.item_id.clone())
        .or_else(|| result.task_id.clone())
        .unwrap_or(result.source_id);
    Some(result)
}

impl Service {
    pub async fn capture(&self, mut input: EventInput) -> Result<(), Failure> {
        let _capture = self.capture_gate.lock().await;
        if matches!(
            input.event_type.as_str(),
            Some(
                "session.review.decided"
                    | "session.review.withdrawn"
                    | "session.review.decided.1"
                    | "session.review.withdrawn.1"
            )
        ) && let Some(JsonValue::String(sid)) = get(&input.data, "sessionID")
        {
            let snapshot = self.deps.store.snapshot().map_err(storage)?;
            let folded = crate::session::review_fold::fold(&snapshot, std::slice::from_ref(sid))
                .map_err(storage)?;
            if let Some(item) = folded
                .into_iter()
                .find(|item| Some(&item.item_id.encode()) == get(&input.data, "itemID"))
                && let JsonValue::Object(data) = &mut input.data
            {
                data.insert("sessionID".into(), item.session_id.encode());
                data.insert("kind".into(), item.deferral.kind.encode());
                data.insert("origin".into(), item.deferral.origin.encode());
                data.insert("payload".into(), item.deferral.payload.encode());
            }
        }
        let Some(notification) = map_event(&input) else {
            return Ok(());
        };
        let snapshot = self.deps.store.snapshot().map_err(storage)?;
        let mut chain = vec![];
        let mut current = Some(notification.session_id.clone());
        while let Some(id) = current {
            if chain.len() >= 64 || chain.contains(&id) {
                break;
            }
            chain.push(id.clone());
            current = crate::skip::get::<SessionTable>(
                &snapshot,
                &tuple_key(&[KeyPart::String(&id)]),
                "MCP Events capture",
            )
            .map_err(storage)?
            .and_then(|row| row.parent_id);
        }
        let root = chain.last().cloned().ok_or_else(unavailable)?;
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = crate::skip::page::<SubscriptionTable>(
                &snapshot,
                after.as_deref(),
                100,
                "MCP Events capture",
            )
            .map_err(storage)?;
            let now = (self.deps.clock)();
            let matched = page
                .records
                .into_iter()
                .filter(|sub| {
                    sub.name.as_str() == Some(notification.name.as_str())
                        && sub.disabled == 0
                        && sub.expires_at > now
                        && (sub.session_id == notification.session_id
                            || (sub.include_descendants == 1 && chain.contains(&sub.session_id)))
                })
                .collect::<Vec<_>>();
            for sub in matched {
                let dedupe = format!(
                    "{}:{}:{}:{}",
                    super::utf8(&sub.id)?,
                    notification.name.as_str(),
                    super::utf8(&notification.source_id)?,
                    notification.state.as_str()
                );
                let notification = &notification;
                let row = Outbox {
                    seq: 0,
                    id: super::random_id("evt_")?,
                    subscription_id: sub.id.clone(),
                    dedupe_key: dedupe.into(),
                    name: notification.name.as_str().into(),
                    session_id: notification.session_id.clone(),
                    root_session_id: root.clone(),
                    state: notification.state.as_str().into(),
                    request_id: notification.request_id.clone(),
                    item_id: notification.item_id.clone(),
                    task_id: notification.task_id.clone(),
                    category: notification.category.clone(),
                    reason: notification.reason.clone(),
                    time_created: input.created,
                    attempts: 0,
                    next_attempt_at: now,
                    delivered_at: None,
                    dead: 0,
                };
                let progress = notification.name == Name::Progress;
                let mut recent = None;
                if progress {
                    let prefix = tuple_key(&[KeyPart::String(&sub.id)]);
                    let mut cursor = None;
                    loop {
                        let entries = crate::skip::index_page::<OutboxTable>(
                            &snapshot,
                            "mcp_event_outbox_subscription_seq_idx",
                            IndexQuery {
                                lower: Bound::Unbounded,
                                upper: Bound::Unbounded,
                                prefix: Some(&prefix),
                                order: IndexOrder::Descending,
                                after: cursor.as_ref(),
                                limit: 100,
                            },
                            "MCP Events capture",
                        )
                        .map_err(storage)?;
                        if let Some(found) = entries.records.iter().find(|record| {
                            record.name == row.name && record.session_id == row.session_id
                        }) {
                            recent = Some(found.clone());
                            break;
                        }
                        if entries.next.is_none() {
                            break;
                        }
                        cursor = entries.next;
                        crate::exec::yield_now().await;
                    }
                }
                if self.recorded(&row.dedupe_key)? {
                    continue;
                }
                self.deps
                    .store
                    .submit(move |tx| {
                        if !tx
                            .index::<OutboxTable>(
                                "mcp_event_outbox_dedupe_idx",
                                &tuple_key(&[KeyPart::String(&row.dedupe_key)]),
                                None,
                                1,
                            )?
                            .is_empty()
                        {
                            return Ok(());
                        }
                        let Some(current) =
                            tx.get::<SubscriptionTable>(&SubscriptionTable::primary_key(&sub))?
                        else {
                            return Ok(());
                        };
                        if current.disabled != 0 || current.expires_at <= now {
                            return Ok(());
                        }
                        if recent.is_some_and(|last| {
                            last.state == row.state && now - last.time_created < 30_000
                        }) {
                            return Ok(());
                        }
                        let mut row = row;
                        row.seq = ycoding_store::mcp_events::next_sequence(tx)?;
                        if row.seq > 9_007_199_254_740_991 {
                            return Err(tx.reject(ycoding_store::Error::Rejected(
                                "MCP Events sequence exceeds the cursor range",
                            )));
                        }
                        OutboxTable::insert(tx, &row)
                    })
                    .map_err(storage)?
                    .await
                    .map_err(storage)?;
                self.delivery_wake.wake();
            }
            if page.next.is_none() {
                break;
            }
            after = page.next;
            crate::exec::yield_now().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{TYPES, map_event};
    use crate::mcp_events::EventInput;
    use ycoding_schema::{
        mcp_events::{Name, State},
        parse_json,
    };

    fn event(event_type: &str, id: &str, data: &str) -> EventInput {
        EventInput {
            event_type: event_type.into(),
            id: id.into(),
            created: 1_700_000_000_000,
            data: parse_json(data).expect("valid json"),
        }
    }

    #[test]
    fn scoped_approvals_notify_without_publishing_the_command_scope() {
        let kind = "session.guardrail.approved.2";
        assert!(TYPES.contains(&kind));
        let approval = map_event(&event(kind, "evt_grant", r#"{"sessionID":"ses_root","ruleIDs":["review"],"execution":"sandboxed","commandScope":"99cab55e1d91a9b4f883bc5d1d129fafc9ed08b9db34c72f3b27373e8ac8d165"}"#)).unwrap();
        assert_eq!(approval.name, Name::GuardrailChanged);
        assert_eq!(approval.state, State::Resolved);
        assert_eq!(approval.reason.unwrap().as_str(), Some("approved"));
        assert!(approval.category.is_none() && approval.request_id.is_none());
    }

    #[test]
    fn maps_permission_and_guardrail_cancellation_events() {
        assert!(TYPES.contains(&"permission.cancelled"));
        assert!(TYPES.contains(&"guardrail.cancelled"));

        let permission = map_event(&event(
            "permission.cancelled",
            "evt_perm_cancel",
            r#"{"sessionID":"ses_root","requestID":"per_123"}"#,
        ))
        .expect("permission.cancelled notification");
        assert_eq!(permission.name, Name::PermissionChanged);
        assert_eq!(permission.state, State::Cancelled);
        assert_eq!(permission.session_id.as_str(), Some("ses_root"));
        assert_eq!(
            permission.request_id.as_ref().and_then(|v| v.as_str()),
            Some("per_123")
        );
        assert_eq!(permission.source_id.as_str(), Some("per_123"));
        assert_eq!(permission.reason, None);

        let guardrail = map_event(&event(
            "guardrail.cancelled",
            "evt_guard_cancel",
            r#"{"rootSessionID":"ses_root","sessionID":"ses_child","requestID":"grq_456","reason":"expired"}"#,
        ))
        .expect("guardrail.cancelled notification");
        assert_eq!(guardrail.name, Name::GuardrailChanged);
        assert_eq!(guardrail.state, State::Cancelled);
        assert_eq!(guardrail.session_id.as_str(), Some("ses_child"));
        assert_eq!(
            guardrail.request_id.as_ref().and_then(|v| v.as_str()),
            Some("grq_456")
        );
        assert_eq!(guardrail.source_id.as_str(), Some("grq_456"));
        assert_eq!(
            guardrail.reason.as_ref().and_then(|v| v.as_str()),
            Some("expired")
        );

        let guardrail_without_reason = map_event(&event(
            "guardrail.cancelled",
            "evt_guard_cancel_plain",
            r#"{"rootSessionID":"ses_root","sessionID":"ses_child","requestID":"grq_789"}"#,
        ))
        .expect("guardrail.cancelled without reason notification");
        assert_eq!(guardrail_without_reason.name, Name::GuardrailChanged);
        assert_eq!(guardrail_without_reason.state, State::Cancelled);
        assert_eq!(guardrail_without_reason.reason, None);

        assert!(
            map_event(&event(
                "permission.cancelled",
                "evt_perm_global",
                r#"{"sessionID":"global","requestID":"per_123"}"#,
            ))
            .is_none()
        );
    }

    #[test]
    fn maps_subagent_task_question_lifecycle_events() {
        let asked = map_event(&event(
            "session.task.updated.1",
            "evt_task_q_asked",
            r#"{"sessionID":"ses_child","change":{"type":"question_asked","question":{"id":"qst_abc","text":"private-question","time":1}}}"#,
        ))
        .expect("question_asked notification");
        assert_eq!(asked.name, Name::QuestionChanged);
        assert_eq!(asked.state, State::Pending);
        assert_eq!(asked.session_id.as_str(), Some("ses_child"));
        assert_eq!(
            asked.task_id.as_ref().and_then(|v| v.as_str()),
            Some("ses_child")
        );
        assert_eq!(
            asked.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_abc")
        );
        assert_eq!(asked.source_id.as_str(), Some("qst_abc"));
        assert_eq!(asked.reason, None);

        let answered = map_event(&event(
            "session.task.updated.1",
            "evt_task_q_answered",
            r#"{"sessionID":"ses_child","change":{"type":"question_answered","answer":{"questionID":"qst_abc","text":"private-answer"}}}"#,
        ))
        .expect("question_answered notification");
        assert_eq!(answered.name, Name::QuestionChanged);
        assert_eq!(answered.state, State::Resolved);
        assert_eq!(answered.session_id.as_str(), Some("ses_child"));
        assert_eq!(
            answered.task_id.as_ref().and_then(|v| v.as_str()),
            Some("ses_child")
        );
        assert_eq!(
            answered.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_abc")
        );
        assert_eq!(answered.source_id.as_str(), Some("qst_abc"));
        assert_eq!(answered.reason, None);

        let timed_out = map_event(&event(
            "session.task.updated.1",
            "evt_task_q_timeout",
            r#"{"sessionID":"ses_child","change":{"type":"question_timed_out","questionID":"qst_abc"}}"#,
        ))
        .expect("question_timed_out notification");
        assert_eq!(timed_out.name, Name::QuestionChanged);
        assert_eq!(timed_out.state, State::Cancelled);
        assert_eq!(timed_out.session_id.as_str(), Some("ses_child"));
        assert_eq!(
            timed_out.task_id.as_ref().and_then(|v| v.as_str()),
            Some("ses_child")
        );
        assert_eq!(
            timed_out.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_abc")
        );
        assert_eq!(timed_out.source_id.as_str(), Some("qst_abc"));
        assert_eq!(
            timed_out.reason.as_ref().and_then(|v| v.as_str()),
            Some("timed_out")
        );
    }

    #[test]
    fn a_review_owned_child_question_is_deferred_not_pending() {
        let asked = map_event(&event(
            "session.task.updated.1",
            "evt_task_q_held",
            r#"{"sessionID":"ses_child","change":{"type":"question_asked","question":{"id":"qst_restart","text":"held","time":1,"deferred":true}}}"#,
        ))
        .expect("deferred question_asked notification");
        assert_eq!(asked.name, Name::QuestionChanged);
        assert_eq!(asked.state, State::Deferred);
        assert_eq!(
            asked.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_restart")
        );
        assert_eq!(asked.source_id.as_str(), Some("qst_restart"));
    }

    #[test]
    fn maps_recovery_review_lifecycle_events() {
        let deferred = map_event(&event(
            "session.review.deferred.1",
            "evt_recovery_deferred",
            r#"{"sessionID":"ses_child","itemID":"rvw_task_restart_1","kind":"recovery","reason":"restart","origin":{"questionID":"qst_restart"},"payload":{"type":"recovery","tools":[{"messageID":"msg_1","callID":"call_1","name":"shell"}]}}"#,
        ))
        .expect("recovery deferred notification");
        assert_eq!(deferred.name, Name::QuestionChanged);
        assert_eq!(deferred.state, State::Deferred);
        assert_eq!(deferred.session_id.as_str(), Some("ses_child"));
        assert_eq!(
            deferred.item_id.as_ref().and_then(|v| v.as_str()),
            Some("rvw_task_restart_1")
        );
        assert_eq!(
            deferred.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_restart")
        );
        assert_eq!(deferred.source_id.as_str(), Some("qst_restart"));
        assert_eq!(
            deferred.category.as_ref().and_then(|v| v.as_str()),
            Some("recovery")
        );
        assert_eq!(
            deferred.reason.as_ref().and_then(|v| v.as_str()),
            Some("restart")
        );

        let decided = map_event(&event(
            "session.review.decided.1",
            "evt_recovery_decided",
            r#"{"sessionID":"ses_child","itemID":"rvw_task_restart_1","kind":"recovery","origin":{"questionID":"qst_restart"},"payload":{"type":"recovery","tools":[]},"decision":{"kind":"recovery","choice":"continue"}}"#,
        ))
        .expect("recovery decided notification");
        assert_eq!(decided.name, Name::QuestionChanged);
        assert_eq!(decided.state, State::Resolved);
        assert_eq!(
            decided.item_id.as_ref().and_then(|v| v.as_str()),
            Some("rvw_task_restart_1")
        );
        assert_eq!(
            decided.request_id.as_ref().and_then(|v| v.as_str()),
            Some("qst_restart")
        );
        assert_eq!(
            decided.category.as_ref().and_then(|v| v.as_str()),
            Some("recovery")
        );
        assert_eq!(
            decided.reason.as_ref().and_then(|v| v.as_str()),
            Some("continue")
        );

        let withdrawn = map_event(&event(
            "session.review.withdrawn.1",
            "evt_recovery_withdrawn",
            r#"{"sessionID":"ses_child","itemID":"rvw_task_restart_1","kind":"recovery","origin":{"questionID":"qst_restart"},"payload":{"type":"recovery","tools":[]},"reason":"task_closed"}"#,
        ))
        .expect("recovery withdrawn notification");
        assert_eq!(withdrawn.name, Name::QuestionChanged);
        assert_eq!(withdrawn.state, State::Cancelled);
        assert_eq!(
            withdrawn.category.as_ref().and_then(|v| v.as_str()),
            Some("recovery")
        );
        assert_eq!(
            withdrawn.reason.as_ref().and_then(|v| v.as_str()),
            Some("task_closed")
        );
    }

    #[test]
    fn maps_question_tool_form_events_consistently_as_form_changed() {
        let created = map_event(&event(
            "form.created",
            "evt_form_q_created",
            r#"{"form":{"id":"frm_q1","sessionID":"ses_root","title":"Questions","metadata":{"kind":"question","source":{"messageID":"msg_1","callID":"call_1"}},"fields":[{"key":"q0","type":"string"}]}}"#,
        ))
        .expect("form.created notification");
        assert_eq!(created.name, Name::FormChanged);
        assert_eq!(created.state, State::Pending);
        assert_eq!(created.session_id.as_str(), Some("ses_root"));
        assert_eq!(
            created.request_id.as_ref().and_then(|v| v.as_str()),
            Some("frm_q1")
        );
        assert_eq!(created.source_id.as_str(), Some("frm_q1"));

        let replied = map_event(&event(
            "form.replied",
            "evt_form_q_replied",
            r#"{"id":"frm_q1","sessionID":"ses_root","answer":{"q0":"yes"}}"#,
        ))
        .expect("form.replied notification");
        assert_eq!(replied.name, Name::FormChanged);
        assert_eq!(replied.state, State::Resolved);
        assert_eq!(
            replied.request_id.as_ref().and_then(|v| v.as_str()),
            Some("frm_q1")
        );

        let cancelled = map_event(&event(
            "form.cancelled",
            "evt_form_q_cancelled",
            r#"{"id":"frm_q1","sessionID":"ses_root"}"#,
        ))
        .expect("form.cancelled notification");
        assert_eq!(cancelled.name, Name::FormChanged);
        assert_eq!(cancelled.state, State::Cancelled);
        assert_eq!(
            cancelled.request_id.as_ref().and_then(|v| v.as_str()),
            Some("frm_q1")
        );
    }
}
