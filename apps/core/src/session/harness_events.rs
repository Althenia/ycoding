use super::{projector, runner::Clock, store::Service};
use crate::harness::{Event, Events};
use async_channel as mpsc;
use std::sync::Arc;
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, event, harness as schema, session};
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

fn identifier(text: &str) -> Result<LosslessString, Error> {
    if text.is_empty() {
        return Err(Error::Rejected("Empty harness identifier"));
    }
    let mut end = text.len().min(128);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(LosslessString::from(&text[..end]))
}

pub fn data(event: &Event) -> Result<Option<(&'static str, JsonValue)>, Error> {
    Ok(Some((
        "session.harness.reflected.1",
        ObjectEncoder::new()
            .field("sessionID", &event.session)
            .field(
                "experiences",
                &schema::Experiences(
                    event
                        .experiences
                        .iter()
                        .take(64)
                        .map(|id| identifier(id))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            )
            .finish(),
    )))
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
        let saved = |id: &str, count: usize| Event {
            session: session::Id::new("ses_harness").unwrap(),
            experiences: vec![id.repeat(512); count],
        };
        let first = saved("a", 1);
        let second = saved("b", 100);
        emitter.emit(first.clone());
        emitter.emit(second.clone());
        emitter.emit(saved("c", 1));
        assert_eq!(
            receiver.try_recv().unwrap().data,
            data(&first).unwrap().unwrap().1
        );
        assert_eq!(
            receiver.try_recv().unwrap().data,
            data(&second).unwrap().unwrap().1
        );
        let mut excessive = saved("d", 1);
        excessive.session =
            session::Id::new(format!("ses_{}", "x".repeat(MAX_STAGE_BYTES))).unwrap();
        emitter.emit(excessive);
        assert!(receiver.is_empty());
        emitter.emit(saved("e", 1));
        assert_eq!(
            receiver.try_recv().unwrap().type_,
            "session.harness.reflected.1"
        );
    }
}
