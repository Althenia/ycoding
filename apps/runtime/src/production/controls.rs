use super::unavailable;
use crate::dispatch::{Boxed, Failure};
use futures_channel::oneshot;
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_core::{
    event_feed, platform::browser::service::Lifecycle, ycoding_schema::session_id::SessionId,
    ycoding_store::Client,
};

pub(super) type Release =
    Arc<dyn Fn(SessionId, Lifecycle) -> Boxed<Result<(), Failure>> + Send + Sync>;
type CatalogChanged =
    Arc<dyn Fn(Option<&ycoding_core::ycoding_schema::location::Ref>) + Send + Sync>;

pub(super) struct Owner {
    #[cfg(test)]
    pub(super) hold_feed: Arc<std::sync::atomic::AtomicBool>,
    stop: watch::Sender<bool>,
    requests: async_channel::Sender<Request>,
    task: Option<ycoding_core::exec::TaskHandle<Result<(), Failure>>>,
}

struct Request {
    release: Option<(SessionId, Lifecycle)>,
    reply: oneshot::Sender<Result<(), Failure>>,
}

impl Request {
    async fn settle(self, release: &Release, failure: &mut Option<Failure>) {
        let result = match self.release {
            Some((session, lifecycle)) => release(session, lifecycle).await,
            None if failure.is_some() => Err(unavailable("control lifecycle release")),
            None => Ok(()),
        };
        if let Err(Err(error)) = self.reply.send(result) {
            failure.get_or_insert(error);
        }
    }
}

type Pending = BTreeMap<SessionId, Vec<Lifecycle>>;

impl Owner {
    pub fn start(
        client: &Client,
        feed: event_feed::Feed,
        catalog: CatalogChanged,
        release: Release,
    ) -> Result<Self, Failure> {
        let notify = Arc::new(WaitQueue::new());
        let subscribe = {
            let notify = notify.clone();
            move || {
                let notified = notify.clone();
                feed.subscribe_consumer(&["catalog.updated"], move || notified.wake())
            }
        };
        let mut subscriber =
            Some(subscribe().map_err(|_| unavailable("control lifecycle subscription"))?);
        let pending = Arc::new(Mutex::new(Some(Pending::new())));
        let committed = Arc::downgrade(&pending);
        let wake = notify.clone();
        client.observe_projections(move |_, _, events, _| {
            let Some(committed) = committed.upgrade() else {
                return false;
            };
            for event in events {
                let lifecycle = match event.type_.as_str() {
                    Some("session.moved.1" | "session.agent.selected.1") => Lifecycle::Moved,
                    Some("session.deleted.2") => Lifecycle::Deleted,
                    Some("session.archived.2") => Lifecycle::Archived,
                    _ => continue,
                };
                let Ok(session) = SessionId::new(event.aggregate_id.clone()) else {
                    tracing::error!("Control lifecycle Session identity is invalid");
                    continue;
                };
                let notify = {
                    let mut guard = committed.lock().unwrap_or_else(PoisonError::into_inner);
                    let Some(changes) = guard.as_mut() else {
                        return false;
                    };
                    let empty = changes.is_empty();
                    let causes = changes.entry(session).or_default();
                    if !causes.contains(&lifecycle) {
                        causes.push(lifecycle);
                    }
                    empty
                };
                if notify {
                    wake.wake();
                }
            }
            true
        });
        let (stop, stopped) = watch::channel(false);
        let (requests, incoming) = async_channel::bounded::<Request>(16);
        #[cfg(test)]
        let hold_feed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        #[cfg(test)]
        let held = hold_feed.clone();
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
                let closing = *stopped.borrow();
                let changes = std::mem::replace(
                    &mut *pending.lock().unwrap_or_else(PoisonError::into_inner),
                    (!closing).then(Pending::new),
                )
                .unwrap_or_default();
                for (session, causes) in changes {
                    for lifecycle in causes {
                        if let Err(error) = release(session.clone(), lifecycle).await {
                            tracing::error!("Control lifecycle release failed");
                            failure.get_or_insert(error);
                        }
                    }
                }
                for count in 1..=event_feed::SUBSCRIBER_CAPACITY {
                    #[cfg(test)]
                    if held.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let Some(current) = &subscriber else { break };
                    let item = match current.next() {
                        Ok(Some(item)) => item,
                        Ok(None) => break,
                        Err(overflow) => {
                            tracing::warn!(
                                capacity = overflow.capacity,
                                "Catalog subscription overflowed; resubscribing"
                            );
                            subscriber = subscribe().ok();
                            if subscriber.is_none() {
                                tracing::error!("Catalog resubscription failed");
                                failure.get_or_insert_with(|| {
                                    unavailable("control lifecycle subscription")
                                });
                            }
                            break;
                        }
                    };
                    if let event_feed::Payload::Ephemeral(event) = &item.payload
                        && matches!(event.data, event_feed::Data::CatalogUpdated(_))
                    {
                        catalog(event.location.as_ref());
                    }
                    if count == event_feed::SUBSCRIBER_CAPACITY {
                        notify.wake();
                    }
                }
                if let Some(request) = request {
                    request.settle(&release, &mut failure).await;
                }
                if closing {
                    while let Ok(request) = incoming.try_recv() {
                        request.settle(&release, &mut failure).await;
                    }
                    return failure.map_or(Ok(()), Err);
                }
            }
        });
        Ok(Self {
            #[cfg(test)]
            hold_feed,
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
