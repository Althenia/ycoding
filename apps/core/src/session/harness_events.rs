use super::{projector, runner::Clock, store::Service};
use crate::harness::{Detail, Event, Events, Mode, Stage};
use async_channel as mpsc;
use std::sync::Arc;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, event, harness as schema, schema::NonNegativeInt,
    session,
};
use ycoding_store::{Error, Receipt, session::NewEvent};

pub(super) fn record_lifecycle(
    store: &Service,
    session: &session::Id,
    run: &event::Id,
    now: i64,
    outcome: Option<schema::RunOutcome>,
) -> Result<Receipt<()>, Error> {
    let event = NewEvent {
        id: match outcome {
            None => run.clone(),
            Some(_) => projector::random_event_id()?,
        }
        .as_lossless()
        .clone(),
        aggregate_id: session.as_lossless().clone(),
        created: now,
        type_: if outcome.is_some() {
            "session.harness.after.1"
        } else {
            "session.harness.before.1"
        }
        .into(),
        data: ObjectEncoder::new()
            .field("sessionID", session)
            .field("runID", run)
            .optional("outcome", &outcome)
            .finish(),
    };
    store.client.submit_owned(
        move |tx| {
            projector::append(tx, &event)?;
            Ok(())
        },
        |_| {},
    )
}

fn stage(stage: Stage) -> schema::Stage {
    match stage {
        Stage::Baseline => schema::Stage::Baseline,
        Stage::Propose => schema::Stage::Propose,
        Stage::Probe => schema::Stage::Probe,
        Stage::Compose => schema::Stage::Compose,
        Stage::Adopt => schema::Stage::Adopt,
    }
}

fn mode(mode: Mode) -> schema::Mode {
    match mode {
        Mode::Adaptive => schema::Mode::Adaptive,
        Mode::Parallel => schema::Mode::Parallel,
        Mode::Sequential => schema::Mode::Sequential,
        Mode::Disabled => schema::Mode::Disabled,
    }
}

fn bounded(text: &str, limit: usize) -> LosslessString {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    LosslessString::from(&text[..end])
}

fn count(value: u64) -> Result<NonNegativeInt, Error> {
    NonNegativeInt::new(value.min(9_007_199_254_740_991) as i64)
        .map_err(|_| Error::Rejected("Invalid harness count"))
}

fn identifier(text: &str) -> Result<LosslessString, Error> {
    if text.is_empty() {
        return Err(Error::Rejected("Empty harness identifier"));
    }
    Ok(bounded(text, 128))
}

pub fn data(event: &Event) -> Result<Option<(&'static str, JsonValue)>, Error> {
    let base = || ObjectEncoder::new().field("sessionID", &event.session);
    let evaluated = |signals: u32, insufficient: bool, skipped: Option<LosslessString>| {
        Ok(Some((
            "session.harness.evaluated.1",
            base()
                .field("stage", &stage(event.stage))
                .field("mode", &mode(event.mode))
                .field("signals", &count(signals.into())?)
                .field("insufficient", &insufficient)
                .optional("skipReason", &skipped)
                .finish(),
        )))
    };
    match &event.detail {
        Detail::CanonicalAdopted => evaluated(0, false, None),
        Detail::Skipped(reason) => {
            let reason = match reason.as_str() {
                known @ ("disabled"
                | "baseline-sufficient"
                | "proposal-unavailable"
                | "proposal-invalid"
                | "no-candidates"
                | "budget-exhausted"
                | "no-probe-results"
                | "no-improvement"
                | "verification-failed"
                | "verification-unavailable"
                | "baseline-unavailable"
                | "advisory-only"
                | "fixture-not-improved"
                | "no-change"
                | "conflict"
                | "canonical-approval-required"
                | "canonical-awaiting-operator"
                | "canonical-conflict"
                | "canonical-unavailable"
                | "canonical-unsupported") => known,
                value if value.starts_with("conflict: ") => "conflict",
                _ => "unknown",
            };
            evaluated(0, false, Some(LosslessString::from(reason)))
        }
        Detail::Baseline {
            signals,
            insufficient,
        } => evaluated(*signals, *insufficient, None),
        Detail::Proposed { candidates } => Ok(Some((
            "session.harness.proposed.1",
            base()
                .field("candidates", &count(*candidates as u64)?)
                .finish(),
        ))),
        Detail::Composed { kept, dropped } => Ok(Some((
            "session.harness.composed.1",
            base()
                .field("kept", &count(*kept as u64)?)
                .field("dropped", &count(*dropped as u64)?)
                .finish(),
        ))),
        Detail::Probed {
            candidate,
            outcome,
            tokens,
            latency_ms,
        } => {
            if outcome.is_empty() {
                return Err(Error::Rejected("Empty harness probe outcome"));
            }
            let outcome = match outcome.as_str() {
                known @ ("completed"
                | "abstained"
                | "exhausted"
                | "failed"
                | "error"
                | "mismatched-execution") => known,
                value if value.starts_with("failed: ") => "failed",
                value if value.starts_with("error: ") => "error",
                value if value.starts_with("mismatched-execution: ") => "mismatched-execution",
                _ => "unknown",
            };
            Ok(Some((
                "session.harness.probed.1",
                base()
                    .field("candidate", &identifier(candidate)?)
                    .field("outcome", &LosslessString::from(outcome))
                    .field("tokens", &count(*tokens)?)
                    .field("latencyMs", &count(*latency_ms)?)
                    .finish(),
            )))
        }
        Detail::Adopted { version, parent } => Ok(Some((
            "session.harness.adopted.1",
            base()
                .field("version", &identifier(&version.0)?)
                .field("parent", &identifier(&parent.0)?)
                .finish(),
        ))),
        Detail::RolledBack { from, to } => Ok(Some((
            "session.harness.rolled-back.1",
            base()
                .field("from", &identifier(&from.0)?)
                .field("to", &identifier(&to.0)?)
                .finish(),
        ))),
        Detail::Reflected { experiences } => Ok(Some((
            "session.harness.reflected.1",
            base()
                .field(
                    "experiences",
                    &schema::Experiences(
                        experiences
                            .iter()
                            .take(64)
                            .map(|id| identifier(id))
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                )
                .finish(),
        ))),
    }
}

const STAGE_CAPACITY: usize = 256;
const MAX_STAGE_BYTES: usize = 16 * 1024;

struct StageRecord {
    session: session::Id,
    type_: &'static str,
    data: JsonValue,
}

impl StageRecord {
    fn prepare(event: &Event) -> Result<Option<Self>, Error> {
        Ok(data(event)?.map(|(type_, data)| Self {
            session: event.session.clone(),
            type_,
            data,
        }))
    }

    async fn append(self, store: &Service, now: i64) -> Result<(), Error> {
        let event = NewEvent {
            id: projector::random_event_id()?.into_lossless(),
            aggregate_id: self.session.into_lossless(),
            created: now,
            type_: self.type_.into(),
            data: self.data,
        };
        store
            .client
            .submit(move |tx| {
                projector::append(tx, &event)?;
                Ok(())
            })?
            .await
    }
}

pub async fn record(store: &Service, event: &Event, now: i64) -> Result<(), Error> {
    if let Some(record) = StageRecord::prepare(event)? {
        record.append(store, now).await?;
    }
    Ok(())
}

pub struct Emitter {
    sender: mpsc::Sender<StageRecord>,
}

impl Emitter {
    pub fn spawn(store: Service, clock: Arc<dyn Clock>) -> Self {
        let (sender, receiver) = mpsc::bounded::<StageRecord>(STAGE_CAPACITY);
        crate::exec::spawn(async move {
            while let Ok(record) = receiver.recv().await {
                if let Err(error) = record.append(&store, clock.now()).await {
                    tracing::warn!(%error, "harness event was not recorded");
                }
            }
        })
        .detach();
        Self { sender }
    }
}

impl Events for Emitter {
    fn emit(&self, event: Event) {
        if event.session.as_lossless().heap_bytes() > MAX_STAGE_BYTES {
            tracing::warn!("harness event exceeded the stage mailbox byte limit");
            return;
        }
        let record = match StageRecord::prepare(&event) {
            Ok(Some(record)) => record,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "harness event was not recorded");
                return;
            }
        };
        if size_of::<StageRecord>()
            + record.session.as_lossless().heap_bytes()
            + record.data.heap_bytes()
            > MAX_STAGE_BYTES
        {
            tracing::warn!("harness event exceeded the stage mailbox byte limit");
            return;
        }
        if self.sender.try_send(record).is_err() {
            tracing::warn!("harness stage mailbox full or closed; event was not recorded");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn stage_mailbox_has_finite_capacity() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([19; 16], 1),
        )
        .unwrap();
        let emitter = Emitter::spawn(
            Service::new(store.client()),
            Arc::new(crate::session::runner::WallClock),
        );
        assert!(
            emitter.sender.capacity().is_some(),
            "stage delivery must bound stalled appends"
        );
    }

    #[test]
    fn stage_mailbox_keeps_accepted_records_in_order_and_recovers_after_drain() {
        let (sender, receiver) = mpsc::bounded(2);
        let emitter = Emitter { sender };
        let stage = |detail| Event {
            session: session::Id::new("ses_harness").unwrap(),
            stage: Stage::Probe,
            mode: Mode::Parallel,
            detail,
        };
        let first = stage(Detail::Skipped("error".repeat(10_000)));
        let second = stage(Detail::Reflected {
            experiences: vec!["x".repeat(512); 100],
        });
        emitter.emit(first.clone());
        emitter.emit(second.clone());
        emitter.emit(stage(Detail::CanonicalAdopted));
        assert_eq!(
            receiver.try_recv().unwrap().data,
            data(&first).unwrap().unwrap().1
        );
        assert_eq!(
            receiver.try_recv().unwrap().data,
            data(&second).unwrap().unwrap().1
        );
        let mut excessive = stage(Detail::CanonicalAdopted);
        excessive.session =
            session::Id::new(format!("ses_{}", "x".repeat(MAX_STAGE_BYTES))).unwrap();
        emitter.emit(excessive);
        assert!(receiver.is_empty());
        emitter.emit(stage(Detail::Proposed { candidates: 1 }));
        assert_eq!(
            receiver.try_recv().unwrap().type_,
            "session.harness.proposed.1"
        );
    }
}
