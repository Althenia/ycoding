use crate::session::{run_coordinator::Outcome, store::Service};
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

#[derive(Default)]
struct State {
    store: Option<Service>,
    in_flight: VecDeque<(NewEvent, Receipt<Event>)>,
    refused: VecDeque<NewEvent>,
}

#[derive(Clone, Default)]
pub(super) struct Queue(Arc<Mutex<State>>);

impl Queue {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) async fn submit(&self, store: &Service, event: NewEvent) -> Outcome {
        self.reap()?;
        if !self.state().refused.is_empty() {
            self.settle().await?;
        }
        while self.state().in_flight.len() >= IN_FLIGHT {
            self.wait_front().await?;
        }
        loop {
            match store.enqueue(event.clone()) {
                Ok(receipt) => {
                    let mut state = self.state();
                    state.store.get_or_insert_with(|| store.clone());
                    state.in_flight.push_back((event, receipt));
                    return Ok(());
                }
                Err(ycoding_store::Error::QueueFull) if !self.state().in_flight.is_empty() => {
                    self.wait_front().await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) async fn settle(&self) -> Outcome {
        let mut failure = None;
        while !self.state().in_flight.is_empty() {
            if let Err(error) = self.wait_front().await {
                failure.get_or_insert(error);
            }
        }
        if let Some(failure) = failure {
            self.state().refused.clear();
            return Err(failure);
        }
        loop {
            let store = self.state().store.clone();
            let event = self.state().refused.front().cloned();
            let (Some(store), Some(event)) = (store, event) else {
                return Ok(());
            };
            store.publish_closing(event).await?;
            self.state().refused.pop_front();
        }
    }

    fn reap(&self) -> Outcome {
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let Some((event, mut receipt)) = self.state().in_flight.pop_front() else {
                return Ok(());
            };
            match Pin::new(&mut receipt).poll(&mut context) {
                Poll::Ready(result) => self.keep_refused(event, result)?,
                Poll::Pending => {
                    self.state().in_flight.push_front((event, receipt));
                    return Ok(());
                }
            }
        }
    }

    async fn wait_front(&self) -> Outcome {
        let Some((event, receipt)) = self.state().in_flight.pop_front() else {
            return Ok(());
        };
        let result = receipt.await;
        self.keep_refused(event, result)
    }

    fn keep_refused(
        &self,
        event: NewEvent,
        result: Result<Event, ycoding_store::Error>,
    ) -> Outcome {
        match result {
            Ok(_) => Ok(()),
            Err(ycoding_store::Error::DiskFull) => {
                self.state().refused.push_back(event);
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}
