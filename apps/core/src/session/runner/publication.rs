use crate::session::{
    run_coordinator::{Error, Outcome},
    store::Service,
};
use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};
use ycoding_store::{
    Receipt,
    session::{Event, NewEvent},
};

const IN_FLIGHT: usize = 64;

#[derive(Clone, Default)]
pub(super) struct Queue(Arc<Mutex<VecDeque<Receipt<Event>>>>);

impl Queue {
    fn receipts(&self) -> std::sync::MutexGuard<'_, VecDeque<Receipt<Event>>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) async fn submit(&self, store: &Service, event: NewEvent) -> Outcome {
        self.reap()?;
        while self.receipts().len() >= IN_FLIGHT {
            self.wait_front().await?;
        }
        loop {
            match store.enqueue(event.clone()) {
                Ok(receipt) => {
                    self.receipts().push_back(receipt);
                    return Ok(());
                }
                Err(ycoding_store::Error::QueueFull) if !self.receipts().is_empty() => {
                    self.wait_front().await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) async fn settle(&self) -> Outcome {
        let mut failure = None;
        while !self.receipts().is_empty() {
            if let Err(error) = self.wait_front().await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn reap(&self) -> Outcome {
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let Some(mut receipt) = self.receipts().pop_front() else {
                return Ok(());
            };
            match Pin::new(&mut receipt).poll(&mut context) {
                Poll::Ready(result) => {
                    result?;
                }
                Poll::Pending => {
                    self.receipts().push_front(receipt);
                    return Ok(());
                }
            }
        }
    }

    async fn wait_front(&self) -> Outcome {
        let Some(receipt) = self.receipts().pop_front() else {
            return Ok(());
        };
        receipt.await.map(|_| ()).map_err(Error::from)
    }
}
