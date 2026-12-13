use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use async_channel as mpsc;
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;

use crate::exec::TaskHandle;

use super::{Error, v6};

type Rebuild = Arc<
    dyn Fn(v6::TransformStage) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'static>>
        + Send
        + Sync,
>;
type Waiter = oneshot::Sender<Result<(), Error>>;
type RebuildFuture = Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'static>>;

const REQUEST_CAPACITY: usize = 64;
const STAGES: [v6::TransformStage; 5] = [
    v6::TransformStage::Agents,
    v6::TransformStage::Commands,
    v6::TransformStage::References,
    v6::TransformStage::Skills,
    v6::TransformStage::Catalog,
];

#[derive(Clone)]
pub struct Reloader {
    inner: Arc<Inner>,
}

struct Inner {
    senders: Vec<mpsc::Sender<Waiter>>,
    stop: watch::Receiver<bool>,
}

impl Reloader {
    pub fn start(
        debounce: Duration,
        stop: watch::Receiver<bool>,
        rebuild: Rebuild,
    ) -> (Self, Vec<TaskHandle<()>>) {
        let mut senders = Vec::with_capacity(STAGES.len());
        let mut tasks = Vec::with_capacity(STAGES.len());
        for stage in STAGES {
            let (sender, receiver) = mpsc::bounded(REQUEST_CAPACITY);
            senders.push(sender);
            tasks.push(crate::exec::spawn_on_pool(worker(
                stage,
                debounce,
                stop.clone(),
                receiver,
                rebuild.clone(),
            )));
        }
        (
            Self {
                inner: Arc::new(Inner { senders, stop }),
            },
            tasks,
        )
    }

    pub async fn request(&self, stage: v6::TransformStage) -> Result<(), Error> {
        self.queue(stage)?.await.unwrap_or(Err(Error::Stopped))
    }

    pub(crate) fn enqueue(&self, stage: v6::TransformStage) -> Result<(), Error> {
        self.queue(stage).map(|_| ())
    }

    fn queue(
        &self,
        stage: v6::TransformStage,
    ) -> Result<oneshot::Receiver<Result<(), Error>>, Error> {
        let index = match stage {
            v6::TransformStage::Agents => 0,
            v6::TransformStage::Commands => 1,
            v6::TransformStage::References => 2,
            v6::TransformStage::Skills => 3,
            v6::TransformStage::Catalog => 4,
            _ => return Err(Error::Unauthorized),
        };
        if *self.inner.stop.borrow() || self.inner.stop.has_changed().is_err() {
            return Err(Error::Stopped);
        }
        let (settle, result) = oneshot::channel();
        match self.inner.senders[index].try_send(settle) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => return Err(Error::Capacity),
            Err(mpsc::TrySendError::Closed(_)) => return Err(Error::Stopped),
        }
        Ok(result)
    }
}

async fn worker(
    stage: v6::TransformStage,
    debounce: Duration,
    mut stop: watch::Receiver<bool>,
    requests: mpsc::Receiver<Waiter>,
    rebuild: Rebuild,
) {
    let mut pending: Vec<Waiter> = Vec::new();
    let mut running: Option<(Vec<Waiter>, RebuildFuture)> = None;
    let mut deadline: Option<Instant> = None;
    let mut requests_open = true;
    enum Step {
        Stop(bool),
        Request(Result<Waiter, mpsc::RecvError>),
        Timer,
        Done(Result<(), Error>),
    }
    loop {
        if *stop.borrow_and_update() {
            break;
        }
        if !requests_open && pending.is_empty() && running.is_none() {
            return;
        }
        let fire_at = (running.is_none() && !pending.is_empty())
            .then_some(deadline)
            .flatten();
        let step = {
            let stop_fut = stop.changed().fuse();
            let req_fut = async {
                if requests_open {
                    requests.recv().await
                } else {
                    std::future::pending().await
                }
            }
            .fuse();
            let timer_fut = async {
                match fire_at {
                    Some(at) => crate::exec::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            }
            .fuse();
            let run_fut = async {
                match running.as_mut() {
                    Some((_, future)) => future.as_mut().await,
                    None => std::future::pending().await,
                }
            }
            .fuse();
            futures_util::pin_mut!(stop_fut, req_fut, timer_fut, run_fut);
            futures_util::select_biased! {
                changed = stop_fut => Step::Stop(changed.is_err()),
                request = req_fut => Step::Request(request),
                _ = timer_fut => Step::Timer,
                result = run_fut => Step::Done(result),
            }
        };
        match step {
            Step::Stop(closed) => {
                if closed || *stop.borrow_and_update() {
                    break;
                }
            }
            Step::Request(request) => match request {
                Ok(waiter) => {
                    pending.push(waiter);
                    deadline = Some(Instant::now() + debounce);
                }
                Err(_) => {
                    requests_open = false;
                    if pending.is_empty() && running.is_none() {
                        return;
                    }
                }
            },
            Step::Timer => {
                let waiters = std::mem::take(&mut pending);
                deadline = None;
                running = Some((waiters, rebuild(stage)));
            }
            Step::Done(result) => {
                if let Some((waiters, _)) = running.take() {
                    for waiter in waiters {
                        let _ = waiter.send(result);
                    }
                }
                if pending.is_empty() {
                    deadline = None;
                } else if deadline.is_none() {
                    deadline = Some(Instant::now() + debounce);
                }
                if !requests_open && pending.is_empty() {
                    return;
                }
            }
        }
    }
    let mut waiters = pending;
    if let Some((mut running_waiters, future)) = running.take() {
        drop(future);
        waiters.append(&mut running_waiters);
    }
    requests.close();
    while let Ok(waiter) = requests.try_recv() {
        waiters.push(waiter);
    }
    for waiter in waiters {
        let _ = waiter.send(Err(Error::Stopped));
    }
}
