use super::unavailable;
use crate::dispatch::{Boxed, Failure};
use futures_channel::oneshot;
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::sync::Arc;
use ycoding_core::{
    event_feed, platform::browser::service::Lifecycle, ycoding_schema::session_id::SessionId,
};

pub(super) type Release =
    Arc<dyn Fn(SessionId, Lifecycle) -> Boxed<Result<(), Failure>> + Send + Sync>;
type CatalogChanged =
    Arc<dyn Fn(Option<&ycoding_core::ycoding_schema::location::Ref>) + Send + Sync>;

pub(super) struct Owner {
    stop: watch::Sender<bool>,
    requests: async_channel::Sender<Request>,
    task: Option<ycoding_core::exec::TaskHandle<Result<(), Failure>>>,
}

struct Request {
    release: Option<(SessionId, Lifecycle)>,
    reply: oneshot::Sender<Result<(), Failure>>,
}

const CONTROL_EVENTS: &[&str] = &[
    "session.moved.1",
    "session.deleted.2",
    "session.archived.2",
    "session.agent.selected.1",
    "catalog.updated",
];

impl Owner {
    pub fn start(
        feed: event_feed::Feed,
        catalog: CatalogChanged,
        release: Release,
    ) -> Result<Self, Failure> {
        let notify = Arc::new(WaitQueue::new());
        let subscribe = {
            let feed = feed.clone();
            let notify = notify.clone();
            move || {
                let notified = notify.clone();
                feed.subscribe_types(event_feed::Scope::Global, CONTROL_EVENTS, move || {
                    notified.wake()
                })
            }
        };
        let mut subscriber =
            subscribe().map_err(|_| unavailable("control lifecycle subscription"))?;
        let (stop, stopped) = watch::channel(false);
        let (requests, incoming) = async_channel::bounded::<Request>(16);
        let task = ycoding_core::exec::spawn(async move {
            use futures_util::FutureExt as _;
            let mut failure = None;
            loop {
                let request = {
                    let mut stop = std::pin::pin!(stopped.changed().fuse());
                    let mut woke = std::pin::pin!(notify.wait().fuse());
                    let mut req = std::pin::pin!(incoming.recv().fuse());
                    futures_util::select! {
                        _ = stop => None,
                        _ = woke => None,
                        request = req => request.ok(),
                    }
                };
                loop {
                    let item = match subscriber.next() {
                        Ok(Some(item)) => item,
                        Ok(None) => break,
                        Err(overflow) => {
                            tracing::warn!(
                                capacity = overflow.capacity,
                                "Control lifecycle subscription overflowed; resubscribing"
                            );
                            match subscribe() {
                                Ok(next) => {
                                    subscriber = next;
                                    break;
                                }
                                Err(_) => {
                                    tracing::error!("Control lifecycle resubscription failed");
                                    return Err(unavailable("control lifecycle subscription"));
                                }
                            }
                        }
                    };
                    if let event_feed::Payload::Ephemeral(event) = &item.payload {
                        if matches!(event.data, event_feed::Data::CatalogUpdated(_)) {
                            catalog(event.location.as_ref());
                        }
                        continue;
                    }
                    let event_feed::Payload::Durable(event) = &item.payload else {
                        continue;
                    };
                    let lifecycle = match event.type_.as_str() {
                        Some("session.moved.1") => Lifecycle::Moved,
                        Some("session.deleted.2") => Lifecycle::Deleted,
                        Some("session.archived.2") => Lifecycle::Archived,
                        Some("session.agent.selected.1") => Lifecycle::Moved,
                        _ => continue,
                    };
                    let Ok(session) = SessionId::new(event.aggregate_id.clone()) else {
                        tracing::error!("Control lifecycle Session identity is invalid");
                        continue;
                    };
                    if let Err(error) = release(session, lifecycle).await {
                        tracing::error!("Control lifecycle release failed");
                        failure.get_or_insert(error);
                    }
                }
                if let Some(request) = request {
                    let result = match request.release {
                        Some((session, lifecycle)) => release(session, lifecycle).await,
                        None if failure.is_some() => Err(unavailable("control lifecycle release")),
                        None => Ok(()),
                    };
                    if let Err(Err(error)) = request.reply.send(result) {
                        failure.get_or_insert(error);
                    }
                }
                if *stopped.borrow() {
                    while let Ok(request) = incoming.try_recv() {
                        let result = match request.release {
                            Some((session, lifecycle)) => release(session, lifecycle).await,
                            None if failure.is_some() => {
                                Err(unavailable("control lifecycle release"))
                            }
                            None => Ok(()),
                        };
                        if let Err(Err(error)) = request.reply.send(result) {
                            failure.get_or_insert(error);
                        }
                    }
                    return failure.map_or(Ok(()), Err);
                }
            }
        });
        Ok(Self {
            stop,
            requests,
            task: Some(task),
        })
    }

    pub async fn release(&self, session: SessionId, lifecycle: Lifecycle) -> Result<(), Failure> {
        self.request(Some((session, lifecycle))).await
    }

    pub async fn flush(&self) -> Result<(), Failure> {
        self.request(None).await
    }

    async fn request(&self, release: Option<(SessionId, Lifecycle)>) -> Result<(), Failure> {
        let (reply, received) = oneshot::channel();
        self.requests
            .send(Request { release, reply })
            .await
            .map_err(|_| unavailable("control lifecycle owner"))?;
        received
            .await
            .map_err(|_| unavailable("control lifecycle settlement"))?
    }

    pub async fn close(mut self) -> Result<(), Failure> {
        let _ = self.stop.send_replace(true);
        match self.task.take() {
            Some(task) => task
                .await
                .map_err(|_| unavailable("control lifecycle worker"))?,
            None => Ok(()),
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
    }
}
