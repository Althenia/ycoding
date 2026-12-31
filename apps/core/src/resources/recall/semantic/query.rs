use super::{Semantic, Status, feed, micros, vectors::normalize};
use crate::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner};
use crate::resources::recall::{SEARCH_LIMIT, SearchControl};
use ring::digest::{Context, SHA256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_QUERIES: usize = 64;
const MAX_QUERY_BYTES: usize = 65_536;
type Digest = [u8; 32];

struct Cached {
    key: Digest,
    vector: Arc<Vec<f32>>,
    _lease: AllocationLease<'static>,
}

#[derive(Default)]
struct Flight {
    result: Mutex<Option<Option<Arc<Vec<f32>>>>>,
    done: Condvar,
    waiters: AtomicUsize,
}

impl Flight {
    fn complete(&self, vector: Option<Arc<Vec<f32>>>) {
        if let Ok(mut slot) = self.result.lock() {
            *slot = Some(vector);
        }
        self.done.notify_all();
    }

    fn wait(&self, control: SearchControl<'_>) -> Option<Vec<f32>> {
        let mut result = control.lock(&self.result)?;
        loop {
            if !control.active() {
                return None;
            }
            if let Some(vector) = result.as_ref() {
                let vector = vector.as_deref()?.clone();
                return control.active().then_some(vector);
            }
            let remaining = control.deadline.saturating_duration_since(Instant::now());
            result = self
                .done
                .wait_timeout(result, remaining.min(Duration::from_millis(10)))
                .ok()?
                .0;
        }
    }
}

pub(super) struct Request {
    key: Digest,
    flight: Arc<Flight>,
    pub prompt: String,
    queued_at: Instant,
    _lease: AllocationLease<'static>,
}

#[derive(Default)]
pub(super) struct Queries {
    cache: VecDeque<Cached>,
    inflight: HashMap<Digest, Arc<Flight>>,
    queue: VecDeque<Request>,
    pub hits: u64,
    pub misses: u64,
    pub coalesced: u64,
    pub failures: u64,
    pub calls: u64,
    pub inference_micros: u64,
    pub wait_micros: u64,
    pub cache_micros: u64,
}

impl Queries {
    pub fn clear(&mut self) {
        for (_, flight) in self.inflight.drain() {
            flight.complete(None);
        }
        self.cache.clear();
        self.queue.clear();
    }

    pub fn take(&mut self) -> Option<Request> {
        while let Some(request) = self.queue.pop_front() {
            if request.flight.waiters.load(Ordering::Acquire) > 0 {
                return Some(request);
            }
            self.inflight.remove(&request.key);
        }
        None
    }

    pub fn finish(
        &mut self,
        request: Request,
        output: Option<Vec<Vec<f32>>>,
        elapsed: Duration,
        dimensions: usize,
    ) {
        self.calls += 1;
        self.inference_micros += micros(elapsed);
        self.wait_micros += micros(request.queued_at.elapsed().saturating_sub(elapsed));
        if self
            .inflight
            .get(&request.key)
            .is_none_or(|current| !Arc::ptr_eq(current, &request.flight))
        {
            return;
        }
        self.inflight.remove(&request.key);
        let result = output
            .filter(|vectors| vectors.len() == 1)
            .and_then(|mut vectors| vectors.pop())
            .and_then(|vector| normalize(vector, dimensions))
            .map(Arc::new);
        if let Some(vector) = &result {
            if request.flight.waiters.load(Ordering::Acquire) > 0 {
                if self.cache.len() >= MAX_QUERIES {
                    self.cache.pop_front();
                }
                let bytes = (vector.len() * 4 + 128) as u64;
                if let Ok(lease) = BudgetRegistry::global().try_reserve(
                    CacheOwner::PreparedQueries,
                    bytes,
                    bytes,
                    false,
                ) {
                    self.cache.push_back(Cached {
                        key: request.key,
                        vector: vector.clone(),
                        _lease: lease,
                    });
                }
            }
        } else {
            self.failures += 1;
        }
        request.flight.complete(result);
    }
}

impl Semantic {
    pub fn query_vector(&self, text: &str) -> Option<Vec<f32>> {
        self.query_controlled(text, SearchControl::default())
    }

    pub fn query_vector_until(
        &self,
        text: &str,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Option<Vec<f32>> {
        self.query_controlled(
            text,
            SearchControl::new(deadline.min(Instant::now() + SEARCH_LIMIT), &|| {
                cancelled.load(Ordering::Acquire)
            }),
        )
    }

    pub(in crate::resources::recall) fn query_controlled(
        &self,
        text: &str,
        control: SearchControl<'_>,
    ) -> Option<Vec<f32>> {
        let started = Instant::now();
        if self.status() != Status::Ready || text.len() > MAX_QUERY_BYTES || !control.active() {
            return None;
        }
        let prefix = self.profile().query_prefix;
        let text = if prefix.is_empty() {
            text
        } else {
            text.trim_start_matches(prefix)
        };
        if text.trim().is_empty() {
            return None;
        }
        let mut hash = Context::new(&SHA256);
        feed(&mut hash, self.cache().revision().as_bytes());
        feed(&mut hash, text.as_bytes());
        let mut key = [0; 32];
        key.copy_from_slice(hash.finish().as_ref());
        let mut queries = control.lock(&self.scope.queries)?;
        if !control.active() {
            return None;
        }
        if let Some(index) = queries.cache.iter().position(|entry| entry.key == key) {
            let cached = queries.cache.remove(index)?;
            let vector = cached.vector.as_ref().clone();
            queries.cache.push_back(cached);
            if !control.active() {
                return None;
            }
            queries.hits += 1;
            queries.cache_micros += micros(started.elapsed());
            return Some(vector);
        }
        queries.misses += 1;
        queries.cache_micros += micros(started.elapsed());
        if crate::exec::CorePool::current_core_id().is_some() {
            queries.failures += 1;
            return None;
        }
        let flight = if let Some(flight) = queries.inflight.get(&key).cloned() {
            queries.coalesced += 1;
            flight
        } else {
            let bytes = (text.len() + prefix.len() + 384) as u64;
            if queries.inflight.len() >= MAX_QUERIES {
                queries.failures += 1;
                return None;
            }
            let Ok(lease) = BudgetRegistry::global().try_reserve(
                CacheOwner::EventAndQueueBuffers,
                bytes,
                bytes,
                false,
            ) else {
                queries.failures += 1;
                return None;
            };
            if !control.active() {
                return None;
            }
            let flight = Arc::new(Flight::default());
            queries.inflight.insert(key, flight.clone());
            queries.queue.push_back(Request {
                key,
                flight: flight.clone(),
                prompt: format!("{prefix}{text}"),
                queued_at: Instant::now(),
                _lease: lease,
            });
            flight
        };
        flight.waiters.fetch_add(1, Ordering::AcqRel);
        drop(queries);
        self.shared.notify();
        let result = flight.wait(control);
        let last = flight.waiters.fetch_sub(1, Ordering::AcqRel) == 1;
        if !control.active() {
            if let Ok(mut queries) = self.scope.queries.try_lock() {
                queries.failures += 1;
                if last
                    && flight.waiters.load(Ordering::Acquire) == 0
                    && queries
                        .inflight
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &flight))
                {
                    queries.inflight.remove(&key);
                    queries
                        .queue
                        .retain(|request| !Arc::ptr_eq(&request.flight, &flight));
                }
            }
            return None;
        }
        result
    }
}

#[cfg(test)]
mod tests;
