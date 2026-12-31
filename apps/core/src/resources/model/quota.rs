use super::super::catalog::field;
use crate::exec::TaskHandle;
use see::sync as watch;
use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    JsonValue, provider,
    provider_usage::{Snapshot, Window},
    schema::NonNegativeInt,
};
pub mod alert_queue;
pub mod forecast;
pub mod pace;
pub mod pace_alerts;
mod service;
pub use service::{Endpoints, QuotaObservation, Service, stored};
mod normalize;
pub use normalize::{
    normalize_antigravity, normalize_claude, normalize_codex, normalize_organization,
};
mod app_server;
pub use app_server::{AppServerCommand, load_app_server};
mod antigravity;
pub use antigravity::load_antigravity;
mod spend;
pub use spend::{LocalSpendRow, local_spend_from_store, local_spend_snapshots};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Request(Option<u16>),
    RequestWithRetry { status: u16, retry_after_ms: u64 },
    InvalidResponse,
    Closed,
    Worker,
    Rpc,
    Timeout,
    BufferLimit,
    Storage,
    ProviderRetired,
    ClientUnavailable,
    ClientUnauthorized,
    Client,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Request(_) | Self::RequestWithRetry { .. } => "Provider usage refresh failed",
            Self::InvalidResponse => "Invalid provider usage response",
            Self::Closed => "Provider usage cache closed",
            Self::Worker => "Provider usage worker failed",
            Self::Rpc => "Codex app-server RPC failed",
            Self::Timeout => "Codex app-server request timed out",
            Self::BufferLimit => "Codex app-server response exceeded 1 MiB",
            Self::Storage => "Provider usage storage failed",
            Self::ProviderRetired => provider::RETIRED_DIAGNOSTIC,
            Self::ClientUnavailable => "Local usage client is unavailable",
            Self::ClientUnauthorized => "Local usage client is not signed in",
            Self::Client => "Local usage client failed",
        })
    }
}
impl std::error::Error for Error {}
type Pending = watch::Receiver<Option<Result<Snapshot, Error>>>;
const CAPACITY: usize = 256;
struct Entry {
    generation: i64,
    value: Option<Snapshot>,
    retry: Option<(i64, Error)>,
    expires_at: i64,
    pending: Option<(u64, Pending)>,
    touched: u64,
}
#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    tasks: Vec<TaskHandle<()>>,
    clock: u64,
    loads: u64,
    closed: bool,
}
impl State {
    fn store(&mut self, key: String, mut entry: Entry) {
        self.clock += 1;
        entry.touched = self.clock;
        self.entries.insert(key, entry);
        while self.entries.len() > CAPACITY {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            self.entries.remove(&oldest);
        }
    }
    fn owns(&self, key: &str, load: u64) -> bool {
        self.entries
            .get(key)
            .and_then(|entry| entry.pending.as_ref())
            .is_some_and(|(id, _)| *id == load)
    }
}
#[derive(Clone, Default)]
pub struct Cache(Arc<Mutex<State>>);
impl Cache {
    pub fn new() -> Self {
        Self::default()
    }
    pub async fn get<F, Fut>(
        &self,
        key: String,
        generation: i64,
        now: i64,
        ttl: i64,
        refresh: bool,
        load: F,
    ) -> Result<Snapshot, Error>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Snapshot, Error>> + Send + 'static,
    {
        let mut receiver = {
            let mut guard = self.0.lock().map_err(|_| Error::Worker)?;
            let state = &mut *guard;
            if state.closed {
                return Err(Error::Closed);
            }
            state.clock += 1;
            let clock = state.clock;
            let current = state.entries.get_mut(&key);
            if let Some(current) = &current
                && let Some((deadline, error)) = current.retry
                && deadline > now
            {
                return current.value.clone().map(Ok).unwrap_or(Err(error));
            }
            let joined = match current {
                Some(current) if current.generation >= generation => {
                    current.touched = clock;
                    if let Some((_, pending)) = &current.pending {
                        Some(pending.clone())
                    } else if let Some(value) = &current.value
                        && (current.generation > generation
                            || (!refresh && current.expires_at > now))
                    {
                        return Ok(value.clone());
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(pending) = joined {
                pending
            } else {
                let previous = state.entries.get(&key).and_then(|e| e.value.clone());
                state.loads += 1;
                let id = state.loads;
                let (sender, receiver) = watch::channel(None);
                state.store(
                    key.clone(),
                    Entry {
                        generation,
                        value: previous.clone(),
                        retry: None,
                        expires_at: 0,
                        pending: Some((id, receiver.clone())),
                        touched: 0,
                    },
                );
                let weak = Arc::downgrade(&self.0);
                let task = crate::exec::spawn(async move {
                    let started = std::time::Instant::now();
                    let loaded = load().await;
                    let Some(state) = weak.upgrade() else {
                        return;
                    };
                    let Ok(mut state) = state.lock() else {
                        let _ = sender.send(Some(Err(Error::Worker)));
                        return;
                    };
                    let owned = state.owns(&key, id);
                    let completed = now
                        .saturating_add(started.elapsed().as_millis().min(i64::MAX as u128) as i64);
                    let result = match loaded {
                        Ok(snapshot) => {
                            if owned {
                                state.store(
                                    key,
                                    Entry {
                                        generation,
                                        value: Some(snapshot.clone()),
                                        retry: None,
                                        expires_at: now.saturating_add(ttl),
                                        pending: None,
                                        touched: 0,
                                    },
                                );
                            }
                            Ok(snapshot)
                        }
                        Err(error) => {
                            let retry = if let Error::RequestWithRetry { retry_after_ms, .. } =
                                error
                            {
                                Some((
                                    completed
                                        .saturating_add(retry_after_ms.min(i64::MAX as u64) as i64),
                                    error,
                                ))
                            } else {
                                None
                            };
                            if let Some(previous) = previous {
                                let mut stale = previous.clone();
                                stale.status = "stale".into();
                                stale.profile = None;
                                stale.message = Some("Provider usage refresh failed".into());
                                if owned {
                                    state.store(
                                        key,
                                        Entry {
                                            generation,
                                            value: Some(stale.clone()),
                                            retry,
                                            expires_at: completed.saturating_add(ttl.min(30_000)),
                                            pending: None,
                                            touched: 0,
                                        },
                                    );
                                }
                                Ok(stale)
                            } else {
                                if owned && retry.is_some() {
                                    state.store(
                                        key,
                                        Entry {
                                            generation,
                                            value: None,
                                            retry,
                                            expires_at: completed,
                                            pending: None,
                                            touched: 0,
                                        },
                                    );
                                } else if owned {
                                    state.entries.remove(&key);
                                }
                                Err(error)
                            }
                        }
                    };
                    let _ = sender.send(Some(result));
                });
                state.tasks.retain(|task| !task.is_finished());
                state.tasks.push(task);
                receiver
            }
        };
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            if receiver.changed().await.is_err() {
                return receiver
                    .borrow_and_update()
                    .clone()
                    .unwrap_or(Err(Error::Worker));
            }
        }
    }
    pub fn peek(&self, key: &str, generation: i64) -> Result<Option<Snapshot>, Error> {
        let state = self.0.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        Ok(state
            .entries
            .get(key)
            .filter(|entry| entry.generation >= generation)
            .and_then(|entry| entry.value.clone()))
    }
    pub fn retry_after(&self, key: &str, generation: i64, now: i64) -> Option<u64> {
        let state = self.0.lock().ok()?;
        let entry = state.entries.get(key)?;
        if entry.generation < generation {
            return None;
        }
        entry
            .retry
            .and_then(|(deadline, _)| (deadline > now).then(|| deadline.saturating_sub(now) as u64))
    }
    pub fn put(&self, key: String, snapshot: Snapshot, now: i64, ttl: i64) -> Result<(), Error> {
        let mut state = self.0.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        state.store(
            key,
            Entry {
                generation: 0,
                value: Some(snapshot),
                retry: None,
                expires_at: now.saturating_add(ttl),
                pending: None,
                touched: 0,
            },
        );
        Ok(())
    }
    pub fn cancel_pending(&self) {
        let tasks = {
            let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            state.entries.retain(|_, entry| {
                entry.pending = None;
                entry.value.is_some() || entry.retry.is_some()
            });
            std::mem::take(&mut state.tasks)
        };
        drop(tasks);
    }
    pub fn clear(&self, key: Option<&str>) -> Result<(), Error> {
        let mut state = self.0.lock().map_err(|_| Error::Worker)?;
        if let Some(key) = key {
            state.entries.remove(key);
            return Ok(());
        }
        state.entries.clear();
        Ok(())
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        let mut tasks = {
            let mut state = self.0.lock().map_err(|_| Error::Worker)?;
            state.closed = true;
            std::mem::take(&mut state.tasks)
        };
        for task in &mut tasks {
            if !task.is_finished() {
                task.abort();
            }
        }
        for task in tasks {
            if let Err(error) = task.await
                && !error.is_cancelled()
            {
                return Err(Error::Worker);
            }
        }
        Ok(())
    }
}
impl Drop for State {
    fn drop(&mut self) {
        for task in &mut self.tasks {
            task.abort();
        }
    }
}

pub fn normalize_openrouter(
    provider: provider::Id,
    label: &str,
    updated: i64,
    response: &JsonValue,
    credits: Option<&JsonValue>,
) -> Result<Snapshot, Error> {
    let data = field(response, "data")
        .filter(|v| matches!(v, JsonValue::Object(_)))
        .ok_or(Error::InvalidResponse)?;
    for key in [
        "usage",
        "usage_daily",
        "usage_weekly",
        "usage_monthly",
        "limit",
        "limit_remaining",
    ] {
        amount(field(data, key))?;
    }
    let mut snapshot = empty(provider, label, updated, "provider_api", "stable");
    if let Some(JsonValue::Bool(free)) = field(data, "is_free_tier") {
        snapshot.label = format!(
            "{label} · {}",
            if *free { "Free tier" } else { "Pay as you go" }
        )
        .into();
    }
    let limit = amount(field(data, "limit"))?;
    let remaining = amount(field(data, "limit_remaining"))?;
    if let Some(limit) = limit.filter(|v| *v != 0.0) {
        let mut window = window("key", "Key Limit", "usd");
        window.limit = Some(limit);
        window.remaining = remaining;
        window.used = remaining.map(|r| (limit - r).max(0.0));
        snapshot.windows.push(window);
    }
    for (id, label, key) in [
        ("daily", "Today", "usage_daily"),
        ("weekly", "This Week", "usage_weekly"),
        ("monthly", "This Month", "usage_monthly"),
    ] {
        if let Some(used) = amount(field(data, key))? {
            let mut window = window(id, label, "usd");
            window.used = Some(used);
            snapshot.windows.push(window);
        }
    }
    if let Some(credits) = credits {
        let data = field(credits, "data").ok_or(Error::InvalidResponse)?;
        let limit = amount(field(data, "total_credits"))?.ok_or(Error::InvalidResponse)?;
        let used = amount(field(data, "total_usage"))?.ok_or(Error::InvalidResponse)?;
        let balance = (limit - used).max(0.0);
        if limit != 0.0 {
            let mut w = window("credits", "Credits", "usd");
            w.limit = Some(limit);
            w.used = Some(used);
            w.remaining = Some(balance);
            snapshot.windows.push(w);
        }
        let mut w = window("balance", "Balance", "usd");
        w.remaining = Some(balance);
        snapshot.windows.push(w);
    }
    Ok(snapshot)
}
pub(crate) fn amount(value: Option<&JsonValue>) -> Result<Option<f64>, Error> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(n)) if n.is_finite() && *n >= 0.0 => Ok(Some(*n)),
        _ => Err(Error::InvalidResponse),
    }
}
pub(crate) fn empty(
    provider: provider::Id,
    label: &str,
    updated: i64,
    source: &str,
    stability: &str,
) -> Snapshot {
    Snapshot {
        provider_id: provider,
        label: label.into(),
        profile: None,
        status: "available".into(),
        source: source.into(),
        stability: stability.into(),
        updated_at: NonNegativeInt::new(updated.max(0)).expect("nonnegative"),
        windows: vec![],
        message: None,
    }
}
pub(crate) fn window(id: &str, label: &str, unit: &str) -> Window {
    Window {
        group: None,
        id: id.into(),
        label: label.into(),
        unit: unit.into(),
        used: None,
        limit: None,
        remaining: None,
        unlimited: None,
        reset_at: None,
        period_seconds: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn cache_drains_finished_task_handles_on_subsequent_loads() {
        let cache = Cache::new();
        for index in 0..8_i64 {
            let result = cache
                .get(
                    format!("key-{index}"),
                    1,
                    index,
                    1_000,
                    false,
                    move || async move {
                        Ok(empty(
                            provider::Id("openai".into()),
                            "OpenAI",
                            index,
                            "provider_api",
                            "stable",
                        ))
                    },
                )
                .await;
            assert!(result.is_ok());
            crate::exec::yield_now().await;
        }
        let remaining = cache.0.lock().unwrap().tasks.len();
        assert!(
            remaining <= 2,
            "finished task handles were not drained: {remaining}"
        );
        cache.shutdown().await.unwrap();
    }
}
