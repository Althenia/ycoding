use super::Error;
use maitake_sync::WaitQueue;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::event_feed::{Feed, Item, Scope, Subscriber};

const FIRST_WAIT: Duration = Duration::from_millis(250);
const LONGEST_WAIT: Duration = Duration::from_secs(8);
const CALM: Duration = Duration::from_secs(60);

pub(super) fn local_fault(cause: &'static str) -> Error {
    tracing::warn!(cause, "remote connection local fault");
    Error::Transport
}

#[derive(Default)]
pub(super) struct Backoff {
    repeats: u32,
    last: Option<Instant>,
}

impl Backoff {
    pub(super) fn next(&mut self, now: Instant) -> Duration {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) >= CALM)
        {
            self.repeats = 0;
        }
        self.last = Some(now);
        let wait = match self.repeats {
            0 => Duration::ZERO,
            repeats => FIRST_WAIT
                .saturating_mul(1 << (repeats - 1).min(5))
                .min(LONGEST_WAIT),
        };
        self.repeats = self.repeats.saturating_add(1);
        wait
    }
}

pub(super) struct Local {
    cause: &'static str,
    types: &'static [&'static str],
    wake: Arc<WaitQueue>,
    subscriber: Option<Subscriber>,
    backoff: Backoff,
    due: Option<Instant>,
}

impl Local {
    pub(super) fn new(
        cause: &'static str,
        feed: &Feed,
        types: &'static [&'static str],
        wake: Arc<WaitQueue>,
    ) -> Self {
        let mut local = Self {
            cause,
            types,
            wake,
            subscriber: None,
            backoff: Backoff::default(),
            due: None,
        };
        local.open(feed, Instant::now());
        local
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.due
    }

    fn open(&mut self, feed: &Feed, now: Instant) -> bool {
        let wake = self.wake.clone();
        match feed.subscribe_types(Scope::Global, self.types, move || wake.wake()) {
            Ok(subscriber) => {
                self.subscriber = Some(subscriber);
                self.due.take().is_some()
            }
            Err(_) => {
                tracing::warn!(cause = self.cause, "local subscription refused; retrying");
                self.due = Some(now + self.backoff.next(now).max(FIRST_WAIT));
                false
            }
        }
    }

    pub(super) fn drain(&mut self, feed: &Feed, now: Instant, mut each: impl FnMut(&Item)) -> bool {
        let mut missed = false;
        if self.subscriber.is_none() {
            if self.due.is_some_and(|due| due > now) {
                return false;
            }
            missed = self.open(feed, now);
        }
        while let Some(subscriber) = &self.subscriber {
            match subscriber.next() {
                Ok(Some(item)) => each(&item),
                Ok(None) => break,
                Err(_) => {
                    tracing::warn!(
                        cause = self.cause,
                        "local subscription overflowed; resubscribing"
                    );
                    self.subscriber = None;
                    self.due = Some(now + self.backoff.next(now));
                }
            }
        }
        missed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_overflow_waits_longer_up_to_a_bound_and_a_calm_minute_resets_it() {
        let mut backoff = Backoff::default();
        let start = Instant::now();
        let waits = (0..8)
            .map(|_| backoff.next(start).as_millis())
            .collect::<Vec<_>>();
        assert_eq!(waits, [0, 250, 500, 1000, 2000, 4000, 8000, 8000]);
        assert_eq!(backoff.next(start + CALM), Duration::ZERO);
    }
}
