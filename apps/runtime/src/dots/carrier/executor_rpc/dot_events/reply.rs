use super::{get, text};
use std::ops::Bound;
use ycoding_core::{
    session::store,
    ycoding_schema::session,
    ycoding_store::{self, IndexOrder, IndexQuery, KeyPart, session::EventTable, tuple_key},
};

pub(super) fn ordinary(
    sessions: &store::Service,
    client: &ycoding_store::Client,
    session_id: &str,
    success_id: &str,
) -> Option<String> {
    let session = session::Id::new(session_id).ok()?;
    let id = session.as_lossless();
    let snapshot = client.snapshot().ok()?;
    let latest = |kind: &str| {
        let prefix = tuple_key(&[KeyPart::String(id), KeyPart::String(&kind.into())]);
        snapshot
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )
            .map(|mut rows| rows.pop().map(|row| row.record))
    };
    let success = latest("session.execution.succeeded.1").ok()??;
    if success.id.as_str()? != success_id {
        return None;
    }
    let start = latest("session.execution.started.1").ok()??;
    let step = latest("session.step.started.1").ok()??;
    let end = latest("session.step.ended.1").ok()??;
    let answer = latest("session.text.ended.1").ok()??;
    let message = text(get(&end.data, "assistantMessageID"))?;
    if start.seq >= step.seq
        || step.seq >= answer.seq
        || answer.seq >= end.seq
        || end.seq >= success.seq
        || text(get(&step.data, "assistantMessageID"))? != message
        || text(get(&answer.data, "assistantMessageID"))? != message
        || text(get(&end.data, "finish"))? != "stop"
        || text(get(&answer.data, "phase")) == Some("commentary")
        || text(get(&answer.data, "text"))?.trim().is_empty()
    {
        return None;
    }
    for kind in [
        "session.work.completed.1",
        "session.execution.failed.1",
        "session.execution.interrupted.1",
        "session.step.failed.1",
        "session.tool.called.1",
        "session.input.admitted.1",
        "session.input.promoted.1",
        "session.revert.committed.1",
    ] {
        if latest(kind).ok()?.is_some_and(|event| event.seq > step.seq) {
            return None;
        }
    }
    let index = sessions.index_snapshot().ok()?;
    let entry = index.get(id)?;
    let root = index.root_id_of(id)?;
    if entry.archived
        || entry.info.revert.is_some()
        || index.activity.owed_roots.contains(root)
        || index.activity.waiting_roots.contains(root)
    {
        return None;
    }
    Some(message.to_owned())
}

#[cfg(test)]
pub(super) mod tests {
    use super::ordinary;
    use ycoding_core::{
        session::{index::Live, store},
        ycoding_schema::{JsonValue, parse_json},
        ycoding_store::session::NewEvent,
    };

    async fn publish(sessions: &store::Service, id: &str, kind: &str, fields: &str) {
        let JsonValue::Object(mut data) = parse_json(fields).unwrap() else {
            unreachable!()
        };
        data.insert("sessionID".into(), JsonValue::String("ses_one".into()));
        sessions
            .publish(NewEvent {
                id: id.into(),
                aggregate_id: "ses_one".into(),
                created: 10,
                type_: kind.into(),
                data: JsonValue::Object(data),
            })
            .await
            .unwrap();
    }

    pub(in super::super) async fn reply(sessions: &store::Service, text: &str) {
        for (id, kind, fields) in [
            (
                "evt_admit",
                "session.input.admitted.1",
                r#"{"inputID":"msg_in","input":{"type":"user","data":{"text":"Hello"},"delivery":"steer"}}"#,
            ),
            ("evt_start", "session.execution.started.1", "{}"),
            (
                "evt_promote",
                "session.input.promoted.1",
                r#"{"inputID":"msg_in"}"#,
            ),
            (
                "evt_step",
                "session.step.started.1",
                r#"{"assistantMessageID":"msg_out","agent":"build","model":{"providerID":"fixture","id":"model"}}"#,
            ),
            (
                "evt_text",
                "session.text.started.1",
                r#"{"assistantMessageID":"msg_out","ordinal":0}"#,
            ),
            ("evt_text_end", "session.text.ended.1", text),
            (
                "evt_stop",
                "session.step.ended.1",
                r#"{"assistantMessageID":"msg_out","finish":"stop","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#,
            ),
            ("evt_success", "session.execution.succeeded.1", "{}"),
        ] {
            publish(sessions, id, kind, fields).await;
        }
    }

    #[compio::test]
    async fn only_current_unblocked_final_reply_without_work_receipt_qualifies() {
        let fixture = crate::production::tests::fixture("{}", "{}");
        let sessions = fixture.sessions();
        let client = fixture.client();
        reply(
            &sessions,
            r#"{"assistantMessageID":"msg_out","ordinal":0,"text":"Hello!"}"#,
        )
        .await;
        let check = || ordinary(&sessions, &client, "ses_one", "evt_success");
        assert_eq!(check().as_deref(), Some("msg_out"));
        assert_eq!(ordinary(&sessions, &client, "ses_one", "evt_old"), None);
        for kind in [Live::Running, Live::Owed, Live::Waiting] {
            let source = sessions.live_source(kind);
            source.publish(["ses_one".into()].into());
            assert_eq!(check(), None);
        }
        assert_eq!(check().as_deref(), Some("msg_out"));
        publish(
            &sessions,
            "evt_done",
            "session.work.completed.1",
            r#"{"inputID":"msg_in","assistantMessageID":"msg_out"}"#,
        )
        .await;
        assert_eq!(check(), None);
    }

    #[compio::test]
    async fn commentary_and_no_op_success_are_not_replies() {
        let fixture = crate::production::tests::fixture("{}", "{}");
        let sessions = fixture.sessions();
        let client = fixture.client();
        reply(
            &sessions,
            r#"{"assistantMessageID":"msg_out","ordinal":0,"text":"Working","phase":"commentary"}"#,
        )
        .await;
        assert_eq!(ordinary(&sessions, &client, "ses_one", "evt_success"), None);
        publish(
            &sessions,
            "evt_restart",
            "session.execution.started.1",
            "{}",
        )
        .await;
        publish(&sessions, "evt_noop", "session.execution.succeeded.1", "{}").await;
        assert_eq!(ordinary(&sessions, &client, "ses_one", "evt_noop"), None);
    }
}
