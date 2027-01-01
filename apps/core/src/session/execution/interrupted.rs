use crate::{
    platform::shell::ledger,
    session::{key, projector, store::Service},
    skip,
};
use std::ops::Bound;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder,
    session_message::{AssistantContent, Info, ToolState},
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    session::{Event, EventTable, MessageTable, NewEvent, SequenceTable, TaskTable},
    tuple_key,
};

pub(crate) const INVALID_STEP: &str =
    "The interrupted step is invalid. No provider or tool action was retried.";
const UNREADABLE_RUN: &str = "The server stopped before this run finished, and a saved record of the run cannot be read. No provider or tool action was retried.";
const STAGE: &str = "interrupted steps";
pub(crate) const LIFECYCLE_TYPES: &[&str] = &[
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
];

impl Service {
    pub async fn reconcile_interrupted(&self, now: i64) -> Result<usize, Error> {
        self.reconcile_interrupted_within(now, None).await
    }

    pub(crate) async fn reconcile_interrupted_within(
        &self,
        now: i64,
        only: Option<&std::collections::BTreeSet<LosslessString>>,
    ) -> Result<usize, Error> {
        let client = self.client.clone();
        let mut candidates = crate::exec::spawn_blocking(move || -> Result<_, Error> {
            const PAGE: usize = 128;
            let snapshot = client.snapshot()?;
            let mut cursor: Option<Vec<u8>> = None;
            let mut candidates = Vec::new();
            loop {
                let page = skip::page::<SequenceTable>(&snapshot, cursor.as_deref(), PAGE, STAGE)?;
                for sequence in page.records {
                    let read =
                        open_in_snapshot(&snapshot, &sequence.aggregate_id).and_then(|event| {
                            event
                                .map(|event| {
                                    snapshot
                                        .get::<TaskTable>(&key(&sequence.aggregate_id))
                                        .map(|task| (event, task))
                                })
                                .transpose()
                        });
                    match read {
                        Ok(Some((event, task))) => {
                            candidates.push((sequence.aggregate_id, event.seq, task));
                        }
                        Ok(None) => {}
                        Err(error) if error.stops_start() => return Err(error),
                        Err(_) => report(&sequence.aggregate_id, skip::UNREADABLE),
                    }
                }
                let Some(next) = page.next else {
                    return Ok(candidates);
                };
                cursor = Some(next);
            }
        })
        .await
        .map_err(|_| Error::Rejected("interrupted reconciliation scan failed"))??;
        candidates.retain(|(id, _, _)| only.is_none_or(|only| only.contains(id)));
        if candidates.is_empty() {
            return Ok(0);
        }
        let owners = ledger::owner_pids(candidates.iter().filter_map(|(_, _, task)| task.as_ref()));
        let processes = if owners.is_empty() {
            Some(ledger::ProcessSnapshot::default())
        } else {
            match ledger::observe(owners).await {
                Ok(snapshot) => Some(snapshot),
                Err(_) => {
                    tracing::warn!("could not verify interrupted child process ownership");
                    None
                }
            }
        };
        let mut reconciled = 0;
        for (aggregate_id, seq, task) in candidates {
            if task.as_ref().is_some_and(|row| {
                processes
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.task_owner(row) != ledger::Owner::Absent)
            }) {
                continue;
            }
            let session = aggregate_id.clone();
            let settled = self
                .client
                .submit_closing(move |tx| {
                    let lifecycle = latest(tx, &aggregate_id, LIFECYCLE_TYPES)?;
                    let Some(lifecycle) = lifecycle.filter(|event| {
                        event.seq == seq
                            && event.type_.as_str() == Some("session.execution.started.1")
                    }) else {
                        return Ok(false);
                    };
                    if tx.get::<TaskTable>(&key(&aggregate_id))? != task {
                        return Ok(false);
                    }
                    let step = latest(tx, &aggregate_id, &["session.step.started.1"])?;
                    let closed = latest(
                        tx,
                        &aggregate_id,
                        &["session.step.ended.1", "session.step.failed.1"],
                    )?;
                    let mut error = ObjectEncoder::new()
                        .field("type", "interrupted")
                        .field("message", "The server stopped before this run finished")
                        .finish();
                    if let Some(step) = step
                        && step.seq > lifecycle.seq
                        && closed.is_none_or(|closed| closed.seq <= step.seq)
                    {
                        match settle_open_step(tx, &aggregate_id, &step, now, &error)? {
                            StepSettlement::Settled => {}
                            StepSettlement::SettledWithPartialDraft(partial_error) => {
                                error = partial_error;
                            }
                            StepSettlement::Invalid => {
                                crate::session::draft::retire_session(tx, &aggregate_id)?;
                                error = ObjectEncoder::new()
                                    .field("type", "recovery_invalid")
                                    .field("message", INVALID_STEP)
                                    .finish();
                            }
                        }
                    } else {
                        crate::session::draft::retire_session(tx, &aggregate_id)?;
                    }
                    append_failed_run(tx, &aggregate_id, now, &error)?;
                    Ok(true)
                })?
                .await;
            let settled = match settled {
                Ok(settled) => settled,
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => {
                    report(&session, skip::UNREADABLE);
                    self.close_unreadable(session, seq, now).await?
                }
            };
            if settled {
                reconciled += 1;
            }
        }
        Ok(reconciled)
    }

    async fn close_unreadable(
        &self,
        aggregate_id: LosslessString,
        seq: i64,
        now: i64,
    ) -> Result<bool, Error> {
        let session = aggregate_id.clone();
        let closed = self
            .client
            .submit_closing(move |tx| {
                if latest(tx, &aggregate_id, LIFECYCLE_TYPES)?.is_none_or(|event| {
                    event.seq != seq || event.type_.as_str() != Some("session.execution.started.1")
                }) {
                    return Ok(false);
                }
                let error = ObjectEncoder::new()
                    .field("type", "interrupted")
                    .field("message", UNREADABLE_RUN)
                    .finish();
                append_failed_run(tx, &aggregate_id, now, &error)?;
                Ok(true)
            })?
            .await;
        match closed {
            Err(error) if !error.stops_start() => {
                report(&session, skip::UNUSABLE);
                Ok(false)
            }
            closed => closed,
        }
    }
}

fn report(session: &LosslessString, reason: &'static str) {
    skip::report(STAGE, &session.to_utf8().unwrap_or_default(), reason);
}

fn append_failed_run(
    tx: &mut Write<'_>,
    aggregate_id: &LosslessString,
    now: i64,
    error: &JsonValue,
) -> Result<(), Error> {
    projector::append(
        tx,
        &NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: aggregate_id.clone(),
            created: now,
            type_: "session.execution.failed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", aggregate_id)
                .field("error", error)
                .finish(),
        },
    )?;
    Ok(())
}

enum StepSettlement {
    Settled,
    SettledWithPartialDraft(JsonValue),
    Invalid,
}

fn settle_open_step(
    tx: &mut Write<'_>,
    session: &LosslessString,
    step: &Event,
    now: i64,
    error: &JsonValue,
) -> Result<StepSettlement, Error> {
    let JsonValue::Object(data) = &step.data else {
        return Err(Error::Rejected("interrupted step ownership is unknown"));
    };
    if &step.aggregate_id != session
        || !matches!(data.get(&"sessionID".into()), Some(JsonValue::String(owner)) if owner == session)
    {
        return Err(Error::Rejected("interrupted step ownership is unknown"));
    }
    let Ok(record) = projector::decode(step) else {
        return Ok(StepSettlement::Invalid);
    };
    let Some(JsonValue::String(assistant)) = record.0.data.0.get(&"assistantMessageID".into())
    else {
        return Ok(StepSettlement::Invalid);
    };
    let Some(row) = tx.get::<MessageTable>(&key(assistant))? else {
        return Ok(StepSettlement::Invalid);
    };
    if &row.session_id != session || row.type_.as_str() != Some("assistant") {
        return Ok(StepSettlement::Invalid);
    }
    let recovered =
        crate::session::draft::recover_open_step(tx, session, assistant, step.seq, now)?;
    let step_error = if recovered {
        ObjectEncoder::new()
            .field("type", "interrupted")
            .field(
                "message",
                "The server stopped before this run finished; partial assistant text was recovered from the last durable checkpoint and no provider or tool call was retried.",
            )
            .finish()
    } else {
        error.clone()
    };
    settle_unfinished_tools(tx, &row, session, assistant, now)?;
    projector::append(
        tx,
        &NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: session.clone(),
            created: now,
            type_: "session.step.failed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", session)
                .field("assistantMessageID", assistant)
                .field("error", &step_error)
                .finish(),
        },
    )?;
    Ok(if recovered {
        StepSettlement::SettledWithPartialDraft(step_error)
    } else {
        StepSettlement::Settled
    })
}

fn settle_unfinished_tools(
    tx: &mut Write<'_>,
    row: &ycoding_store::session::Message,
    session: &LosslessString,
    assistant: &LosslessString,
    now: i64,
) -> Result<(), Error> {
    let Info::Assistant(message) = row.info()? else {
        return Ok(());
    };
    for part in message.content {
        let AssistantContent::Tool(tool) = part else {
            continue;
        };
        let (kind, message, executed) = match tool.state {
            ToolState::Streaming(_) => (
                "tool.input-json",
                "Tool call arguments were incomplete when the service restarted and were not executed. Retry the call if it is still needed.",
                false,
            ),
            ToolState::Running(_) => (
                "aborted",
                "The server stopped before the tool result was recorded. Its effect is unknown and it was not retried. Check what happened before trying again.",
                tool.executed == Some(true),
            ),
            _ => continue,
        };
        projector::append(
            tx,
            &NewEvent {
                id: projector::random_event_id()?.as_lossless().clone(),
                aggregate_id: session.clone(),
                created: now,
                type_: "session.tool.failed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", session)
                    .field("assistantMessageID", assistant)
                    .field("callID", &tool.id)
                    .field("executed", &executed)
                    .field(
                        "error",
                        &ObjectEncoder::new()
                            .field("type", kind)
                            .field("message", message)
                            .finish(),
                    )
                    .finish(),
            },
        )?;
    }
    Ok(())
}

pub(crate) fn open(tx: &mut Write<'_>, aggregate: &LosslessString) -> Result<bool, Error> {
    Ok(latest(tx, aggregate, LIFECYCLE_TYPES)?
        .is_some_and(|event| event.type_.as_str() == Some("session.execution.started.1")))
}

pub(in crate::session) fn latest(
    tx: &mut Write<'_>,
    aggregate: &LosslessString,
    types: &[&str],
) -> Result<Option<Event>, Error> {
    types
        .iter()
        .map(|type_| {
            let prefix = tuple_key(&[
                KeyPart::String(aggregate),
                KeyPart::String(&(*type_).into()),
            ]);
            Ok(tx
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
                )?
                .into_iter()
                .next()
                .map(|row| row.record))
        })
        .collect::<Result<Vec<_>, Error>>()
        .map(|events| events.into_iter().flatten().max_by_key(|event| event.seq))
}

pub(crate) fn open_in_snapshot(
    snapshot: &Snapshot,
    aggregate: &LosslessString,
) -> Result<Option<Event>, Error> {
    LIFECYCLE_TYPES
        .iter()
        .map(|type_| {
            let prefix = tuple_key(&[
                KeyPart::String(aggregate),
                KeyPart::String(&(*type_).into()),
            ]);
            Ok(snapshot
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
                )?
                .into_iter()
                .next()
                .map(|row| row.record))
        })
        .collect::<Result<Vec<_>, Error>>()
        .map(|events| events.into_iter().flatten().max_by_key(|event| event.seq))
        .map(|latest| {
            latest.filter(|event| event.type_.as_str() == Some("session.execution.started.1"))
        })
}

pub(crate) fn requires_repair(snapshot: &Snapshot, id: &LosslessString) -> Result<bool, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(id),
        KeyPart::String(&"session.execution.failed.1".into()),
    ]);
    let failures = snapshot.index_range::<EventTable>(
        "event_aggregate_type_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Descending,
            after: None,
            limit: 1,
        },
    )?;
    Ok(failures
        .first()
        .is_some_and(|row| invalid_recovery(&row.record)))
}

pub(crate) fn requires_repair_in(tx: &mut Write<'_>, id: &LosslessString) -> Result<bool, Error> {
    Ok(latest(tx, id, &["session.execution.failed.1"])?
        .as_ref()
        .is_some_and(invalid_recovery))
}

fn invalid_recovery(event: &Event) -> bool {
    let JsonValue::Object(data) = &event.data else {
        return false;
    };
    matches!(data.get(&"error".into()), Some(JsonValue::Object(error)) if matches!(error.get(&"type".into()), Some(JsonValue::String(kind)) if kind.as_str() == Some("recovery_invalid")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use ycoding_schema::{parse_json, session_message};

    #[compio::test]
    async fn clean_store_submits_zero_write_transactions() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        for (session, end_type, end_data) in [
            (
                "ses_one",
                "session.execution.succeeded.1",
                r#"{"sessionID":"ses_one"}"#,
            ),
            (
                "ses_two",
                "session.execution.failed.1",
                r#"{"sessionID":"ses_two","error":{"type":"interrupted","message":"stopped"}}"#,
            ),
        ] {
            service
                .publish(NewEvent {
                    id: format!("evt_start_{session}").into(),
                    aggregate_id: session.into(),
                    created: 1,
                    type_: "session.execution.started.1".into(),
                    data: parse_json(&format!(r#"{{"sessionID":"{session}"}}"#)).unwrap(),
                })
                .await
                .unwrap();
            service
                .publish(NewEvent {
                    id: format!("evt_end_{session}").into(),
                    aggregate_id: session.into(),
                    created: 2,
                    type_: end_type.into(),
                    data: parse_json(end_data).unwrap(),
                })
                .await
                .unwrap();
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let hold = store
            .client()
            .submit(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let reconciled =
            crate::exec::timeout(Duration::from_secs(2), service.reconcile_interrupted(10))
                .await
                .expect("clean reconcile_interrupted must not submit write transactions")
                .unwrap();
        assert_eq!(reconciled, 0);

        release_tx.send(()).unwrap();
        hold.await.unwrap();
    }

    #[compio::test]
    async fn interrupted_sessions_are_settled_and_recheck_submits_zero_writes() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        service
            .publish(NewEvent {
                id: "evt_clean_start".into(),
                aggregate_id: "ses_one".into(),
                created: 1,
                type_: "session.execution.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: "evt_clean_end".into(),
                aggregate_id: "ses_one".into(),
                created: 2,
                type_: "session.execution.succeeded.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: "evt_open_start".into(),
                aggregate_id: "ses_two".into(),
                created: 3,
                type_: "session.execution.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_two"}"#).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: "evt_open_step".into(),
                aggregate_id: "ses_two".into(),
                created: 4,
                type_: "session.step.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_two","assistantMessageID":"msg_open","agent":"build","model":{"providerID":"local","id":"test"}}"#).unwrap(),
            })
            .await
            .unwrap();

        assert_eq!(service.reconcile_interrupted(20).await.unwrap(), 1);
        let (_, message) = service
            .message(&session_message::Id::new("msg_open").unwrap())
            .unwrap()
            .unwrap();
        let Info::Assistant(assistant) = message else {
            panic!("expected assistant message");
        };
        assert_eq!(
            assistant.error.unwrap().r#type.as_str(),
            Some("interrupted")
        );
        assert_eq!(assistant.time.completed.unwrap().epoch_millis(), 20);

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let hold = store
            .client()
            .submit(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let rerun = crate::exec::timeout(Duration::from_secs(2), service.reconcile_interrupted(21))
            .await
            .expect("second reconcile_interrupted must not submit write transactions")
            .unwrap();
        assert_eq!(rerun, 0);

        release_tx.send(()).unwrap();
        hold.await.unwrap();
    }
}
