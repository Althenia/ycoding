use crate::session::retention::Settings;
use chrono::{DateTime, SecondsFormat};
use futures_util::FutureExt;
use std::ops::Bound;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ycoding_schema::{DomainDecode, DomainEncode, LosslessString, schema::Int, telemetry};
use ycoding_store::analytics::Error as AnalyticsError;
use ycoding_store::{Client, KeyPart, TableSpec, Write, resources, session::Document, tuple_key};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const MAX_ROWS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Storage,
    Derived,
    Disabled,
    InvalidSample,
    InvalidConsent,
    InvalidCursor,
    InvalidLimit,
}
impl From<ycoding_store::Error> for Error {
    fn from(_: ycoding_store::Error) -> Self {
        Self::Storage
    }
}

#[derive(Debug)]
pub enum PruningError {
    Store(ycoding_store::Error),
    Analytics(AnalyticsError),
    Worker(crate::exec::TaskError),
}

impl PruningError {
    pub fn category(&self) -> &'static str {
        use ycoding_store::Error as StoreError;

        match self {
            Self::Store(error) | Self::Analytics(AnalyticsError::Store(error)) => match error {
                StoreError::QueueFull => "storage request queue full",
                StoreError::SnapshotLimit => "storage snapshot limit reached",
                StoreError::StorageBudgetExceeded => "storage budget exhausted",
                StoreError::DiskFull => "less than 256 MB free on this disk",
                StoreError::Domain {
                    kind: "transaction_work_limit",
                    ..
                } => "storage transaction work limit reached",
                StoreError::Incompatible(_) => "incompatible storage",
                StoreError::WriterFenced | StoreError::WriterPanicked => "storage writer fenced",
                StoreError::CommitUncertain(_) | StoreError::RollbackFailed(_) => {
                    "storage transaction outcome uncertain"
                }
                StoreError::Io(_) => "storage I/O failed",
                StoreError::Closed => "storage closed",
                _ => "storage operation failed",
            },
            Self::Analytics(AnalyticsError::Deadline) => "analytics maintenance deadline exceeded",
            Self::Analytics(AnalyticsError::Invalid | AnalyticsError::Privacy) => {
                "analytics state changed during maintenance"
            }
            Self::Analytics(AnalyticsError::Cancelled) => "analytics maintenance cancelled",
            Self::Analytics(error) if derived_engine_unavailable(error) => {
                "analytics engine unavailable"
            }
            Self::Analytics(_) => "analytics maintenance failed",
            Self::Worker(_) => "analytics maintenance worker stopped",
        }
    }
}

impl From<ycoding_store::Error> for PruningError {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<PruningError> for Error {
    fn from(error: PruningError) -> Self {
        match error {
            PruningError::Analytics(error) if derived_engine_unavailable(&error) => Self::Derived,
            _ => Self::Storage,
        }
    }
}

#[derive(Clone)]
pub struct Service {
    store: Client,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    settings: Arc<dyn Fn() -> Settings + Send + Sync>,
}
impl Service {
    pub fn new(store: Client, settings: Arc<dyn Fn() -> Settings + Send + Sync>) -> Self {
        Self::with_clock(
            store,
            Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i64
            }),
            settings,
        )
    }
    pub fn with_clock(
        store: Client,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
        settings: Arc<dyn Fn() -> Settings + Send + Sync>,
    ) -> Self {
        Self {
            store,
            clock,
            settings,
        }
    }
    fn cutoff(&self, now: i64) -> i64 {
        now.saturating_sub((self.settings)().latency_days.saturating_mul(DAY_MS))
    }

    pub fn consent(&self) -> Result<telemetry::ConsentState, Error> {
        let row = self
            .store
            .snapshot()?
            .get::<resources::ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?;
        Ok(telemetry::ConsentState {
            notice_version: telemetry::NoticeVersion,
            consent: row
                .map(|row| {
                    if row.notice_version != telemetry::CURRENT_NOTICE_VERSION
                        || ![0, 1].contains(&row.enabled)
                        || row.decided_at < 0
                    {
                        return Err(Error::InvalidConsent);
                    }
                    Ok(telemetry::Consent {
                        enabled: row.enabled == 1,
                        notice_version: telemetry::NoticeVersion,
                        decided_at: Int::new(row.decided_at).map_err(|_| Error::InvalidConsent)?,
                    })
                })
                .transpose()?,
        })
    }
    pub async fn set_consent(
        &self,
        input: telemetry::ConsentInput,
    ) -> Result<telemetry::Consent, Error> {
        let decided_at = (self.clock)();
        let consent = telemetry::Consent::decode(
            &ycoding_schema::ObjectEncoder::new()
                .field("enabled", &input.enabled)
                .field("noticeVersion", &input.notice_version)
                .field(
                    "decidedAt",
                    &Int::new(decided_at).map_err(|_| Error::InvalidConsent)?,
                )
                .finish(),
        )
        .map_err(|_| Error::InvalidConsent)?;
        let enabled = input.enabled;
        if enabled {
            erase_telemetry(&self.store).await?;
        }
        self.store
            .submit(move |tx| {
                if enabled {
                    while resources::erase_telemetry_batch(tx)? {}
                }
                resources::ConsentTable::put(
                    tx,
                    &resources::Consent {
                        id: 1,
                        enabled: i64::from(enabled),
                        notice_version: telemetry::CURRENT_NOTICE_VERSION,
                        decided_at,
                    },
                )?;
                if !enabled {
                    resources::begin_telemetry_erasure(tx, decided_at)?;
                }
                Ok(())
            })?
            .await?;
        self.finish_erasure_behind()?;
        Ok(consent)
    }
    fn finish_erasure_behind(&self) -> Result<(), PruningError> {
        let snapshot = self.store.snapshot()?;
        if !purge_owed(&snapshot)? && !resources::telemetry_erasure_owed(&snapshot)? {
            return Ok(());
        }
        drop(snapshot);
        let store = self.store.clone();
        crate::exec::spawn_on_pool(async move {
            let mut pause = Duration::from_secs(1);
            loop {
                let finished = match erase_telemetry(&store).await {
                    Ok(()) => purge_pending(&store, Purge::Complete).await,
                    Err(error) => Err(error.into()),
                };
                let Err(error) = finished else { return };
                if store.snapshot().is_err()
                    || matches!(&error, PruningError::Analytics(cause) if derived_engine_unavailable(cause))
                {
                    return;
                }
                tracing::warn!(
                    cause = error.category(),
                    "telemetry erasure failed and will be retried"
                );
                crate::exec::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(60));
            }
        })
        .detach();
        Ok(())
    }
    pub async fn append(&self, samples: Vec<telemetry::Sample>) -> Result<usize, Error> {
        let batch = telemetry::Batch::decode(&telemetry::Batch { samples }.encode())
            .map_err(|_| Error::InvalidSample)?;
        if !batch.samples.iter().all(valid_sample) {
            return Err(Error::InvalidSample);
        }
        let received_at = (self.clock)();
        let cutoff = self.cutoff(received_at);
        if received_at < 0 {
            return Err(Error::Storage);
        }
        let samples = batch
            .samples
            .iter()
            .map(|sample| Document::<telemetry::Sample<LosslessString>>::new(sample.encode()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::InvalidSample)?;
        self.store
            .submit(move |tx| {
                if !allowed(tx)? {
                    return Ok(Err(Error::Disabled));
                }
                prune(tx, cutoff)?;
                for sample in &samples {
                    resources::append_latency(tx, received_at, sample)?;
                }
                let count = tx.table_len::<resources::LatencyTable>()? as usize;
                let mut excess = count.saturating_sub(MAX_ROWS);
                while excess > 0 {
                    let page = tx.scan::<resources::LatencyTable>(
                        Bound::Unbounded,
                        Bound::Unbounded,
                        excess.min(128),
                    )?;
                    if page.is_empty() {
                        return Err(ycoding_store::Error::Rejected("inconsistent latency count"));
                    }
                    for row in &page {
                        resources::LatencyTable::expire(
                            tx,
                            &resources::LatencyTable::primary_key(row),
                        )?;
                    }
                    excess -= page.len();
                }
                Ok(Ok(samples.len()))
            })?
            .await?
    }
    pub async fn list(
        &self,
        limit: Option<usize>,
        before: Option<&str>,
    ) -> Result<telemetry::Page, Error> {
        let limit = limit.unwrap_or(60);
        if !(1..=200).contains(&limit) {
            return Err(Error::InvalidLimit);
        }
        let before = before.map(parse_cursor).transpose()?;
        let service = self.clone();
        crate::exec::spawn_read_blocking(move || service.page(limit, before))
            .await
            .map_err(|_| Error::Storage)?
    }
    fn page(&self, limit: usize, before: Option<i64>) -> Result<telemetry::Page, Error> {
        let cutoff = self.cutoff((self.clock)());
        let snapshot = self.store.snapshot()?;
        let mut page = telemetry::Page {
            data: Vec::with_capacity(limit),
            cursor: telemetry::Cursor { next: None },
        };
        if !resources::telemetry_allowed(&snapshot, &[])? {
            return Ok(page);
        }
        let mut upper = before.map(|id| tuple_key(&[KeyPart::I64(id)]));
        let mut last = None;
        'pages: loop {
            let take = (limit + 1 - page.data.len()).max(16);
            let rows = snapshot.scan_ordered::<resources::LatencyTable>(
                Bound::Unbounded,
                upper.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                ycoding_store::IndexOrder::Descending,
                take,
            )?;
            let done = rows.len() < take;
            upper = rows.last().map(resources::LatencyTable::primary_key);
            for row in rows {
                if row.received_at < cutoff {
                    continue;
                }
                let Ok(sample) = telemetry::Sample::decode(row.sample.value()) else {
                    continue;
                };
                if page.data.len() == limit {
                    page.cursor.next = last.map(|id| encode_cursor(id).into());
                    break 'pages;
                }
                last = Some(row.id);
                page.data.push(telemetry::PageEntry {
                    received_at: Int::new(row.received_at).map_err(|_| Error::Storage)?,
                    sample,
                });
            }
            if done {
                break;
            }
        }
        self.store
            .analytics()
            .map_err(|error| Error::from(PruningError::Analytics(error)))?
            .fence(snapshot)
            .map_err(|error| Error::from(PruningError::Analytics(error)))?;
        Ok(page)
    }
    pub async fn prune(&self) -> Result<(), PruningError> {
        self.prune_with(Purge::Complete).await
    }
    async fn prune_with(&self, purge: Purge) -> Result<(), PruningError> {
        let cutoff = self.cutoff((self.clock)());
        self.store.submit(move |tx| prune(tx, cutoff))?.await?;
        purge_pending(&self.store, purge).await
    }
    pub async fn housekeeping(
        &self,
        mut shutdown: see::sync::Receiver<bool>,
        on_error: impl Fn(PruningError) + Send + 'static,
    ) -> Result<crate::exec::TaskHandle<()>, PruningError> {
        if *shutdown.borrow() {
            return Ok(crate::exec::spawn(async {}));
        }
        if resources::telemetry_erasure_owed(&self.store.snapshot()?)? {
            self.finish_erasure_behind()?;
        }
        let run_now = match self.prune_with(Purge::Brief).await {
            Ok(()) => false,
            Err(error @ PruningError::Analytics(AnalyticsError::Deadline)) => {
                on_error(error);
                true
            }
            Err(error) if matches!(&error, PruningError::Analytics(cause) if derived_engine_unavailable(cause)) =>
            {
                on_error(error);
                false
            }
            Err(error) => return Err(error),
        };
        let service = self.clone();
        Ok(crate::exec::spawn(async move {
            let period = Duration::from_secs(3600);
            let mut interval = crate::exec::interval_at(
                std::time::Instant::now() + if run_now { Duration::ZERO } else { period },
                period,
            );
            interval.set_missed_tick_behavior(crate::exec::MissedTickBehavior::Delay);
            loop {
                if *shutdown.borrow_and_update() {
                    return;
                }
                let ticked = {
                    let tick = interval.tick().fuse();
                    let changed = shutdown.changed().fuse();
                    futures_util::pin_mut!(tick, changed);
                    futures_util::select! {
                        _ = tick => true,
                        changed = changed => {
                            if changed.is_err() {
                                return;
                            }
                            false
                        }
                    }
                };
                if ticked {
                    let purge = Purge::Until(shutdown.clone());
                    if let Err(error) = service.prune_with(purge).await
                        && !*shutdown.borrow()
                    {
                        on_error(error);
                    }
                } else if *shutdown.borrow_and_update() {
                    return;
                }
            }
        }))
    }
}

pub(crate) fn allowed(tx: &mut Write<'_>) -> Result<bool, ycoding_store::Error> {
    Ok(tx
        .get::<resources::ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?
        .is_some_and(|row| {
            row.enabled == 1
                && row.notice_version == telemetry::CURRENT_NOTICE_VERSION
                && row.decided_at >= 0
                && Int::new(row.decided_at).is_ok()
        }))
}
fn prune(tx: &mut Write<'_>, cutoff: i64) -> Result<(), ycoding_store::Error> {
    crate::session::runner::success::expire(tx, cutoff)?;
    loop {
        let page = tx.index_range::<resources::LatencyTable>(
            "web_latency_received_at_idx",
            ycoding_store::IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Excluded(&tuple_key(&[KeyPart::I64(cutoff)])),
                prefix: None,
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )?;
        if page.is_empty() {
            break;
        }
        for row in page {
            resources::LatencyTable::expire(
                tx,
                &resources::LatencyTable::primary_key(&row.record),
            )?;
        }
    }
    Ok(())
}

pub(crate) enum Purge {
    Complete,
    Brief,
    Until(see::sync::Receiver<bool>),
}

impl Purge {
    pub(crate) async fn run(
        self,
        handle: ycoding_store::analytics::Handle,
    ) -> Result<Result<(), AnalyticsError>, crate::exec::TaskError> {
        let stop = match self {
            Self::Complete => {
                return crate::exec::spawn_blocking(move || handle.purge()).await;
            }
            Self::Brief => {
                return crate::exec::spawn_blocking(move || handle.purge_briefly()).await;
            }
            Self::Until(stop) => stop,
        };
        let stopped = stop.clone();
        let purge = crate::exec::spawn_blocking(move || {
            handle.purge_unless(|| *stopped.borrow() || stopped.has_changed().is_err())
        });
        futures_util::select_biased! {
            result = purge.fuse() => result,
            _ = stop.changed().fuse() => Ok(Err(AnalyticsError::Cancelled)),
        }
    }
}

async fn erase_telemetry(store: &Client) -> Result<(), ycoding_store::Error> {
    if resources::telemetry_erasure_owed(&store.snapshot()?)? {
        while store
            .submit_background(resources::erase_telemetry_batch)?
            .await?
        {}
    }
    Ok(())
}

fn purge_owed(snapshot: &ycoding_store::Snapshot) -> Result<bool, ycoding_store::Error> {
    Ok(snapshot
        .get::<ycoding_store::analytics::DeliveryTable>(&[])?
        .is_some_and(|state| state.purge_all || !state.purges.is_empty()))
}

async fn purge_pending(store: &Client, purge: Purge) -> Result<(), PruningError> {
    if !purge_owed(&store.snapshot()?)? {
        return Ok(());
    }
    let handle = store.analytics().map_err(PruningError::Analytics)?;
    purge
        .run(handle)
        .await
        .map_err(PruningError::Worker)?
        .map_err(PruningError::Analytics)
}
pub fn derived_engine_unavailable(error: &ycoding_store::analytics::Error) -> bool {
    use ycoding_store::analytics::Error;
    matches!(
        error,
        Error::Unavailable
            | Error::Closed
            | Error::Busy
            | Error::Configuration
            | Error::Io(_)
            | Error::Duck(_)
    )
}
fn valid_sample(sample: &telemetry::Sample) -> bool {
    let at = match sample {
        telemetry::Sample::Request(row) => {
            if (row.reason.is_some() && row.outcome != telemetry::Outcome::Unavailable)
                || row.queue_ms.get() + row.settlement_ms.map_or(0, |n| n.get())
                    != row.total_ms.get()
            {
                return false;
            }
            &row.at
        }
        telemetry::Sample::LongTask(row) => &row.at,
        telemetry::Sample::Client(row) => &row.at,
    };
    at.as_str()
        .and_then(|at| {
            DateTime::parse_from_rfc3339(at)
                .ok()
                .map(|parsed| parsed.to_rfc3339_opts(SecondsFormat::Millis, true) == at)
        })
        .unwrap_or(false)
}
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
fn encode_cursor(id: i64) -> String {
    let mut output = String::new();
    for chunk in id.to_string().as_bytes().chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for index in 0..chunk.len() + 1 {
            output.push(ALPHABET[((n >> (18 - 6 * index)) & 63) as usize] as char);
        }
    }
    output
}
fn parse_cursor(cursor: &str) -> Result<i64, Error> {
    if cursor.is_empty() || cursor.len() > 256 {
        return Err(Error::InvalidCursor);
    }
    let mut bytes = Vec::new();
    let mut bits = 0u32;
    let mut count = 0;
    for byte in cursor.bytes() {
        let n = ALPHABET
            .iter()
            .position(|b| *b == byte)
            .ok_or(Error::InvalidCursor)?;
        bits = (bits << 6) | n as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::InvalidCursor)?;
    let id: i64 = text.parse().map_err(|_| Error::InvalidCursor)?;
    if id <= 0 || id > 9_007_199_254_740_991 || encode_cursor(id) != cursor {
        return Err(Error::InvalidCursor);
    }
    Ok(id)
}
