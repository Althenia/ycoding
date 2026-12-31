use super::{
    Arm, Guidance, Limits, Lineage, Mode, Owner, Prior, Stop, Summary, Task, digest,
    discovery::{Cycle, Learning},
    evidence::History,
    now,
    recovery::PendingProbe,
};
use crate::{
    exec::{
        blocking_oldest_wait_ms,
        budgets::BudgetRegistry,
        governor::{GaugeSample, Governor, PressureBand, classify_pressure},
    },
    platform,
    resources::staging,
    session::store::Service,
    tools::code_mode::Cancellation,
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const JOURNAL: &str = "trials.json";
const CANCEL: &str = "cancel.json";
const OWNER: &str = "owner.lock";
const CONTROL: &str = "control.lock";
const KEY: &str = "integrity.key";
const DIRECTORY: &str = "refinement-v1";
pub(super) const DAY: i64 = 86_400_000;
const MAX_ROWS: usize = 128;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const MAX_CALLS: u32 = 12;

impl Limits {
    pub(super) fn bounded(mut self, task: &Task) -> Result<Self, Stop> {
        if self.mode == Mode::Disabled {
            return Err(Stop::Disabled);
        }
        if self.steps == 0 || self.max_depth == 0 || self.max_items == 0 || self.max_item_bytes == 0
        {
            return Err(Stop::InvalidLimits);
        }
        let fits = |arm| {
            Guidance::ALL.into_iter().any(|delta| {
                delta.arm() == arm && delta.text().len() <= self.max_item_bytes as usize
            })
        };
        let enough = if self.mode == Mode::Parallel {
            fits(Arm::General) && fits(Arm::Domain)
        } else {
            fits(Arm::General) || fits(Arm::Domain)
        };
        if !enough {
            return Err(Stop::InvalidLimits);
        }
        if self.max_attempts < if self.mode == Mode::Parallel { 6 } else { 5 } {
            return Err(Stop::AttemptLimit);
        }
        if self.max_tokens < task.input().len() as u64 + 256 {
            return Err(Stop::TokenLimit);
        }
        if self.max_latency_ms == 0 {
            return Err(Stop::TimeLimit);
        }
        if self.max_cost_microusd == 0 {
            return Err(Stop::SpendLimit);
        }
        if self.max_concurrency == 0 {
            return Err(Stop::ConcurrencyLimit);
        }
        if task.primary.signals() < self.min_signals {
            return Err(Stop::InsufficientSignals);
        }
        self.steps = self.steps.min(4);
        self.max_depth = self.max_depth.min(4);
        self.max_items = self.max_items.min(2);
        self.max_item_bytes = self.max_item_bytes.min(512);
        self.recall_limit = self.recall_limit.min(2);
        self.max_attempts = self.max_attempts.min(MAX_CALLS);
        self.max_tokens = self.max_tokens.min(65_536);
        self.max_latency_ms = self.max_latency_ms.min(300_000);
        self.max_concurrency =
            self.max_concurrency
                .min(if self.mode == Mode::Parallel { 2 } else { 1 });
        self.max_cost_microusd = self.max_cost_microusd.min(2_000_000);
        Ok(self)
    }
}

fn unavailable(_: io::Error) -> Stop {
    Stop::Storage
}

fn existing(data: &Path) -> Result<Option<PathBuf>, Stop> {
    let path = data.join(DIRECTORY);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_dir() && private(&meta) => Ok(Some(path)),
        _ => Err(Stop::Storage),
    }
}

#[cfg(unix)]
fn private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o077 == 0
        && (meta.is_dir() || meta.nlink() == 1)
}

#[cfg(not(unix))]
fn private(_: &fs::Metadata) -> bool {
    true
}

pub(super) struct Lease(File);

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

enum Access {
    Inspect,
    Owner,
    Control,
    TryControl,
}

fn lock(directory: &Path, access: Access, create: bool) -> Result<Lease, Stop> {
    let name = match access {
        Access::Inspect | Access::Owner => OWNER,
        Access::Control | Access::TryControl => CONTROL,
    };
    let mut options = File::options();
    options
        .create(create)
        .read(true)
        .write(!matches!(access, Access::Inspect))
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(staging::unix::FLAGS);
    }
    let file = options.open(directory.join(name)).map_err(unavailable)?;
    let meta = file.metadata().map_err(unavailable)?;
    if !meta.is_file() || !private(&meta) {
        return Err(Stop::Storage);
    }
    let result = match access {
        Access::Inspect => file.try_lock_shared(),
        Access::Owner | Access::TryControl => file.try_lock(),
        Access::Control => {
            file.lock().map_err(unavailable)?;
            return Ok(Lease(file));
        }
    };
    result.map_err(|e| match e {
        fs::TryLockError::WouldBlock => Stop::Busy,
        fs::TryLockError::Error(_) => Stop::Storage,
    })?;
    Ok(Lease(file))
}

fn read<T: serde::de::DeserializeOwned + Default>(
    directory: &Path,
    name: &str,
    max: u64,
) -> Result<T, Stop> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(staging::unix::FLAGS);
    }
    let file = match options.open(directory.join(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(_) => return Err(Stop::Storage),
    };
    let meta = file.metadata().map_err(unavailable)?;
    if !meta.is_file() || !private(&meta) || meta.len() > max {
        return Err(Stop::Storage);
    }
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() as u64 != meta.len() {
        return Err(Stop::Storage);
    }
    serde_json::from_slice(&bytes).map_err(|_| Stop::Storage)
}

fn write(directory: &Path, name: &str, rows: impl serde::Serialize) -> Result<(), Stop> {
    let bytes = serde_json::to_vec(&rows).map_err(|_| Stop::Storage)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Stop::Storage);
    }
    let mut stage = staging::Stage::create(directory, staging::CATALOG).map_err(unavailable)?;
    let result = stage
        .file
        .write_all(&bytes)
        .and_then(|()| stage.file.sync_all())
        .and_then(|()| fs::rename(&stage.path, directory.join(name)));
    if result.is_err() {
        let _ = fs::remove_file(stage.path);
        return Err(Stop::Storage);
    }
    #[cfg(unix)]
    File::open(directory)
        .and_then(|file| file.sync_all())
        .map_err(unavailable)?;
    Ok(())
}

fn cancelled(directory: &Path, id: &str) -> Result<bool, Stop> {
    Ok(read::<String>(directory, CANCEL, 64)? == id)
}

fn valid_id(id: &str) -> bool {
    id.len() == 30 && id.starts_with("htr_") && id[4..].bytes().all(|c| c.is_ascii_alphanumeric())
}

fn scope(repository: &str) -> Result<(), Stop> {
    if !repository.strip_prefix("repo_").is_some_and(|value| {
        value.len() == 64
            && value
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }) {
        return Err(Stop::Scope);
    }
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub(super) rows: Vec<Summary>,
    histories: BTreeMap<String, History>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) pending: Vec<PendingProbe>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    learning: BTreeMap<String, Learning>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    journal: Journal,
    tag: [u8; 32],
}

pub(super) fn key(directory: &Path) -> Result<hmac::Key, Stop> {
    let bytes = read::<Option<[u8; 32]>>(directory, KEY, 256)?.ok_or(Stop::Storage)?;
    Ok(hmac::Key::new(hmac::HMAC_SHA256, &bytes))
}

impl Journal {
    fn bytes(&self) -> Result<Vec<u8>, Stop> {
        serde_json::to_vec(self).map_err(|_| Stop::Storage)
    }

    pub(super) fn write(self, directory: &Path) -> Result<(), Stop> {
        let tag = hmac::sign(&key(directory)?, &self.bytes()?);
        write(
            directory,
            JOURNAL,
            Sealed {
                journal: self,
                tag: tag.as_ref().try_into().map_err(|_| Stop::Storage)?,
            },
        )
    }

    fn retain_history(&mut self) {
        self.learning.retain(|repository, learning| {
            learning.retain(&self.rows, repository);
            !learning.cycles.is_empty()
        });
        self.histories.retain(|repository, history| {
            history.retain(&self.rows, repository);
            !history.is_empty()
        });
    }
}

fn journal(directory: &Path) -> Result<Journal, Stop> {
    let Some(sealed) = read::<Option<Sealed>>(directory, JOURNAL, MAX_BYTES)? else {
        if directory.join(JOURNAL).try_exists().map_err(unavailable)?
            || directory.join(KEY).try_exists().map_err(unavailable)?
        {
            return Err(Stop::Storage);
        }
        return Ok(Journal::default());
    };
    hmac::verify(&key(directory)?, &sealed.journal.bytes()?, &sealed.tag)
        .map_err(|_| Stop::Storage)?;
    let rows = &sealed.journal.rows;
    if rows.len() > MAX_ROWS
        || sealed.journal.pending.len() > 2
        || (!sealed.journal.pending.is_empty()
            && !rows.last().is_some_and(|row| {
                row.owner_key.is_some()
                    && row.finished_ms.is_none()
                    && row.in_flight as usize == sealed.journal.pending.len()
            }))
        || rows.iter().any(|row| {
            !valid_id(&row.id)
                || row.probes.len() > MAX_CALLS as usize
                || row.attempts > MAX_CALLS
                || row.source_checks.is_some_and(|checks| {
                    row.discovery.is_none()
                        || checks > row.limits.max_attempts
                        || checks > MAX_CALLS
                })
                || row.in_flight > 2
                || row.proposals.len() > 8
                || row.started_ms > now()
        })
    {
        return Err(Stop::Storage);
    }
    Ok(sealed.journal)
}

pub(super) fn recover(directory: &Path, rows: &mut [Summary]) -> Result<(), Stop> {
    for row in rows.iter_mut().filter(|row| row.finished_ms.is_none()) {
        row.cancellation_requested = cancelled(directory, &row.id)?;
        row.recovered = true;
        row.stop = Some(if row.cancellation_requested {
            Stop::Cancelled
        } else {
            Stop::Interrupted
        });
        row.finished_ms = Some(row.started_ms.saturating_add(row.elapsed_ms as i64));
        row.incumbent_retained = true;
        if row.in_flight != 0 {
            row.tokens = None;
            row.cost_microusd = None;
        }
    }
    Ok(())
}

pub fn results(data: &Path, repository: &str) -> Result<Vec<Summary>, Stop> {
    scope(repository)?;
    retained(data, |row| row.repository == repository)
}

pub(crate) fn latest(
    data: &Path,
    keys: &std::collections::BTreeSet<&str>,
    since: i64,
) -> Result<Option<Summary>, Stop> {
    Ok(retained(data, |row| {
        row.discovery.is_none() && row.started_ms >= since && keys.contains(row.repository.as_str())
    })?
    .into_iter()
    .next())
}

fn retained(data: &Path, eligible: impl Fn(&Summary) -> bool) -> Result<Vec<Summary>, Stop> {
    let Some(directory) = existing(data)? else {
        return Ok(Vec::new());
    };
    let mut rows = journal(&directory)?.rows;
    if rows.iter().any(|row| row.finished_ms.is_none()) {
        match lock(&directory, Access::Inspect, false) {
            Ok(_guard) => {
                rows = journal(&directory)?.rows;
                recover(&directory, &mut rows)?;
            }
            Err(Stop::Busy) => {
                if let Some(row) = rows.last_mut() {
                    row.cancellation_requested = cancelled(&directory, &row.id)?;
                }
            }
            Err(stop) => return Err(stop),
        }
    }
    let cutoff = now() - 7 * DAY;
    rows.retain(|row| eligible(row) && row.started_ms >= cutoff);
    rows.reverse();
    Ok(rows)
}

pub fn cancel(data: &Path, id: &str) -> Result<bool, Stop> {
    if !valid_id(id) {
        return Err(Stop::UnsafeInput);
    }
    let Some(directory) = existing(data)? else {
        return Ok(false);
    };
    let _control = lock(&directory, Access::Control, false)?;
    match lock(&directory, Access::Inspect, false) {
        Ok(_) => return Ok(false),
        Err(Stop::Busy) => {}
        Err(stop) => return Err(stop),
    }
    if !journal(&directory)?
        .rows
        .last()
        .is_some_and(|row| row.id == id && row.finished_ms.is_none())
    {
        return Ok(false);
    }
    if !cancelled(&directory, id)? {
        write(&directory, CANCEL, id)?;
    }
    Ok(true)
}

pub fn lineage(data: &Path, repository: &str) -> Result<Lineage, Stop> {
    scope(repository)?;
    let Some(directory) = existing(data)? else {
        return Ok(History::default().view());
    };
    let mut state = journal(&directory)?;
    state.rows.retain(|row| row.started_ms >= now() - 7 * DAY);
    state.retain_history();
    Ok(state
        .histories
        .remove(repository)
        .unwrap_or_default()
        .view())
}

fn recent_journal(directory: &Path) -> Result<Journal, Stop> {
    let mut state = journal(directory)?;
    state.rows.retain(|row| row.started_ms >= now() - 7 * DAY);
    state.retain_history();
    Ok(state)
}

pub fn learning(data: &Path, repository: &str) -> Result<Learning, Stop> {
    scope(repository)?;
    let Some(directory) = existing(data)? else {
        return Ok(Learning::default());
    };
    Ok(recent_journal(&directory)?
        .learning
        .remove(repository)
        .unwrap_or_default())
}

pub(crate) fn latest_discovery(
    data: &Path,
    keys: &std::collections::BTreeSet<&str>,
    since: i64,
) -> Result<Option<Cycle>, Stop> {
    let Some(directory) = existing(data)? else {
        return Ok(None);
    };
    let mut state = recent_journal(&directory)?;
    let selected = state
        .learning
        .iter_mut()
        .filter(|(key, _)| keys.contains(key.as_str()))
        .filter_map(|(_, history)| history.active())
        .filter(|cycle| cycle.started_ms >= since)
        .max_by_key(|cycle| cycle.started_ms);
    Ok(selected.cloned())
}

pub fn revert_learning(
    data: &Path,
    repository: &str,
    expected: &str,
    previous: &str,
) -> Result<Learning, Stop> {
    scope(repository)?;
    let directory = existing(data)?.ok_or(Stop::Stale)?;
    let _control = lock(&directory, Access::TryControl, false)?;
    let _owner = lock(&directory, Access::Owner, false)?;
    let mut state = recent_journal(&directory)?;
    if state.rows.iter().any(|r| r.finished_ms.is_none()) {
        return Err(Stop::Busy);
    }
    let history = state.learning.get_mut(repository).ok_or(Stop::Stale)?;
    history.revert(expected, previous)?;
    let view = history.clone();
    state.write(&directory)?;
    Ok(view)
}

pub fn load_prior(data: &Path, task: &Task, limits: Limits) -> Result<Option<Prior>, Stop> {
    let limits = task.limits(limits)?;
    if limits.recall_limit == 0 {
        return Ok(None);
    }
    let Some(directory) = existing(data)? else {
        return Ok(None);
    };
    let state = journal(&directory)?;
    Ok(state
        .histories
        .get(task.repository())
        .and_then(|history| history.prior(task, limits)))
}

pub fn rollback(data: &Path, repository: &str, expected_revision: &str) -> Result<Lineage, Stop> {
    scope(repository)?;
    let directory = existing(data)?.ok_or(Stop::Stale)?;
    let _control = lock(&directory, Access::Control, false)?;
    let _owner = lock(&directory, Access::Inspect, false)?;
    let mut state = journal(&directory)?;
    if state
        .rows
        .iter()
        .any(|row| row.owner_key.is_some() && row.finished_ms.is_none())
    {
        return Err(Stop::Busy);
    }
    state.rows.retain(|row| row.started_ms >= now() - 7 * DAY);
    state.retain_history();
    let history = state.histories.get_mut(repository).ok_or(Stop::Stale)?;
    history.rollback(expected_revision)?;
    let view = history.view();
    state.write(&directory)?;
    Ok(view)
}

pub(super) struct Locked {
    pub(super) directory: PathBuf,
    pub(super) owner: Arc<Lease>,
    pub(super) control: Lease,
    pub(super) state: Journal,
}

impl Locked {
    pub(super) fn acquire(data: &Path, task: &Task, guard: Option<&Owner>) -> Result<Self, Stop> {
        let data = data.canonicalize().map_err(unavailable)?;
        if data.starts_with(&task.root) {
            return Err(Stop::UnsafeInput);
        }
        let directory = data.join(DIRECTORY);
        if guard.is_none() {
            ycoding_crash::ensure_private_directory(&directory).map_err(unavailable)?;
        }
        if existing(&data)?.is_none() {
            return Err(Stop::Storage);
        }
        let initialize = guard.is_none()
            && !directory.join(KEY).try_exists().map_err(unavailable)?
            && !directory.join(JOURNAL).try_exists().map_err(unavailable)?;
        let control = lock(&directory, Access::TryControl, initialize)?;
        let owner = match guard {
            Some(guard) => guard.lease(&directory, task)?,
            None => Arc::new(lock(&directory, Access::Owner, initialize)?),
        };
        let state = journal(&directory)?;
        if state
            .rows
            .iter()
            .any(|row| row.owner_key.is_some() && row.finished_ms.is_none())
        {
            return Err(Stop::Busy);
        }
        if !directory.join(KEY).try_exists().map_err(unavailable)? {
            if !initialize {
                return Err(Stop::Storage);
            }
            write(
                &directory,
                KEY,
                platform::random::<32>().map_err(unavailable)?,
            )?;
            Journal::default().write(&directory)?;
        }
        Ok(Self {
            directory,
            owner,
            control,
            state,
        })
    }

    pub(super) fn interrupted(data: &Path) -> Result<Self, Stop> {
        let data = data.canonicalize().map_err(|_| Stop::Scope)?;
        let directory = existing(&data)?.ok_or(Stop::Scope)?;
        let control = lock(&directory, Access::TryControl, false)?;
        let owner = Arc::new(lock(&directory, Access::Owner, false)?);
        let state = journal(&directory)?;
        Ok(Self {
            directory,
            owner,
            control,
            state,
        })
    }
}

pub struct Ticket {
    _owner: Arc<Lease>,
    directory: PathBuf,
    id: String,
    pub(super) cancellation: Cancellation,
    pub(super) start: Instant,
    pub(super) deadline: Instant,
}

impl Ticket {
    pub(super) fn finish_discovery(
        &self,
        outcome: Result<Cycle, Stop>,
        checks: u32,
    ) -> Result<Learning, Stop> {
        let _control = lock(&self.directory, Access::Control, false)?;
        let mut state = journal(&self.directory)?;
        let row = state
            .rows
            .last_mut()
            .filter(|row| row.id == self.id && row.discovery.is_some() && row.finished_ms.is_none())
            .ok_or(Stop::Stale)?;
        row.elapsed_ms = self.start.elapsed().as_millis() as u64;
        row.source_checks = Some(checks);
        row.finished_ms = Some(now());
        let result = self.checkpoint().and(outcome).and_then(|cycle| {
            let history = state.learning.entry(row.repository.clone()).or_default();
            history.record(cycle)?;
            Ok(history.clone())
        });
        row.stop = result.as_ref().err().copied();
        row.cancellation_requested = row.stop == Some(Stop::Cancelled);
        state.write(&self.directory)?;
        result
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn checkpoint(&self) -> Result<(), Stop> {
        if self.cancellation.is_cancelled() || cancelled(&self.directory, &self.id)? {
            return Err(Stop::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(Stop::TimeLimit);
        }
        Task::check_pressure(None, Duration::ZERO)
    }

    pub(super) async fn save(
        self: &Arc<Self>,
        summary: &mut Summary,
        finish: bool,
    ) -> Result<(), Stop> {
        if summary.in_flight != 0 {
            return Err(summary.stop.unwrap_or(Stop::MissingReceipt));
        }
        self.persist(summary, finish, Vec::new()).await
    }

    pub(super) async fn reserve_batch(
        self: &Arc<Self>,
        summary: &mut Summary,
        pending: Vec<PendingProbe>,
    ) -> Result<(), Stop> {
        if pending.is_empty() || pending.len() > summary.limits.max_concurrency as usize {
            return Err(Stop::ConcurrencyLimit);
        }
        if summary.owner_key.is_none() || summary.in_flight != 0 {
            return Err(Stop::Scope);
        }
        let count = pending.len() as u32;
        if summary.attempts + count > summary.limits.max_attempts {
            return Err(Stop::AttemptLimit);
        }
        let mut reservation = summary.clone();
        reservation.in_flight = count;
        reservation.max_in_flight = reservation.max_in_flight.max(count);
        reservation.reserved_tokens = summary.tokens.ok_or(Stop::MissingUsage)?;
        reservation.reserved_microusd =
            summary.cost_microusd.ok_or(Stop::MissingUsage)?.max(0) as u64;
        for slot in &pending {
            reservation.reserved_tokens = reservation
                .reserved_tokens
                .checked_add(slot.tokens)
                .filter(|n| *n <= summary.limits.max_tokens)
                .ok_or(Stop::TokenLimit)?;
            reservation.reserved_microusd = reservation
                .reserved_microusd
                .checked_add(slot.cost)
                .filter(|n| *n <= summary.limits.max_cost_microusd)
                .ok_or(Stop::SpendLimit)?;
        }
        self.persist(&mut reservation, false, pending).await?;
        *summary = reservation;
        Ok(())
    }

    async fn persist(
        self: &Arc<Self>,
        summary: &mut Summary,
        finish: bool,
        pending: Vec<PendingProbe>,
    ) -> Result<(), Stop> {
        let ticket = self.clone();
        let mut row = summary.clone();
        *summary = crate::exec::spawn_blocking(move || {
            let _control = lock(&ticket.directory, Access::Control, false)?;
            let mut state = journal(&ticket.directory)?;
            let current = state
                .rows
                .last_mut()
                .filter(|entry| entry.id == ticket.id && entry.finished_ms.is_none())
                .ok_or(Stop::Stale)?;
            if current.owner_key != row.owner_key
                || (!pending.is_empty() && !state.pending.is_empty())
            {
                return Err(Stop::Stale);
            }
            let check = ticket.checkpoint();
            row.elapsed_ms = ticket.start.elapsed().as_millis() as u64;
            if finish {
                row.finished_ms = Some(now());
                row.cancellation_requested = check == Err(Stop::Cancelled);
                row.stop = if row.cancellation_requested {
                    Some(Stop::Cancelled)
                } else {
                    row.stop.or(check.err())
                };
                row.incumbent_retained = true;
                if row.stop.is_none()
                    && let Err(reason) = state
                        .histories
                        .entry(row.repository.clone())
                        .or_default()
                        .record(&mut row)
                {
                    row.stop = Some(reason);
                }
            } else {
                check?;
            }
            state.pending = pending;
            *current = row.clone();
            state.write(&ticket.directory)?;
            Ok::<_, Stop>(row)
        })
        .await
        .map_err(|_| Stop::Storage)??;
        Ok(())
    }
}

impl Task {
    pub fn check_pressure(store: Option<&Service>, scheduling_delay: Duration) -> Result<(), Stop> {
        let budgets = BudgetRegistry::global();
        let writer_age = store.map_or(Duration::ZERO, |store| {
            store.client.write_queue_telemetry().1
        });
        let sample = GaugeSample {
            managed_bytes: budgets.total_physical_bytes(),
            managed_capacity: budgets.total_hard_bytes(),
            queue_age_ms: blocking_oldest_wait_ms().max(writer_age.as_millis() as u64),
            scheduling_delay_ms: scheduling_delay.as_millis() as u64,
            ..GaugeSample::default()
        };
        let pressure = Governor::global()
            .current()
            .pressure
            .max(classify_pressure(&sample));
        if pressure >= PressureBand::Elevated {
            return Err(Stop::Pressure);
        }
        Ok(())
    }

    pub fn limits(&self, limits: Limits) -> Result<Limits, Stop> {
        limits.bounded(self)
    }

    pub fn reserve(
        &self,
        data: &Path,
        limits: Limits,
        cancellation: &Cancellation,
    ) -> Result<Ticket, Stop> {
        self.admit(data, limits, cancellation, None, None)
            .map(|(ticket, _)| ticket)
    }

    pub(super) fn admit(
        &self,
        data: &Path,
        limits: Limits,
        cancellation: &Cancellation,
        guard: Option<&Owner>,
        prior: Option<&Prior>,
    ) -> Result<(Ticket, Summary), Stop> {
        self.reserve_inner(data, limits, cancellation, guard, prior, None)
    }

    pub(super) fn reserve_inner(
        &self,
        data: &Path,
        limits: Limits,
        cancellation: &Cancellation,
        guard: Option<&Owner>,
        prior: Option<&Prior>,
        discovery: Option<String>,
    ) -> Result<(Ticket, Summary), Stop> {
        let start = Instant::now();
        let limits = self.limits(limits)?;
        if cancellation.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        Self::check_pressure(None, Duration::ZERO)?;
        let Locked {
            directory,
            owner,
            control: _control,
            mut state,
        } = Locked::acquire(data, self, guard)?;
        let owner_key = guard.map(Owner::key);
        let rows = &mut state.rows;
        recover(&directory, rows)?;
        let started_ms = now();
        rows.retain(|row| row.started_ms >= started_ms - 7 * DAY);
        if discovery.is_some()
            && rows
                .iter()
                .any(|row| row.repository == self.repository() && row.discovery == discovery)
        {
            return Err(Stop::RepeatedOwner);
        }
        if owner_key.is_some() && rows.iter().any(|row| row.owner_key == owner_key) {
            return Err(Stop::RepeatedOwner);
        }
        while rows.len() >= MAX_ROWS {
            if rows[0].started_ms >= started_ms - DAY {
                return Err(Stop::Busy);
            }
            rows.remove(0);
        }
        state.retain_history();
        if let Some(supplied) = prior
            && state
                .histories
                .get(self.repository())
                .and_then(|history| history.prior(self, limits))
                .as_ref()
                != Some(supplied)
        {
            return Err(Stop::InvalidPrior);
        }
        let rows = &mut state.rows;
        let charged = |row: &&Summary| row.started_ms >= started_ms - DAY;
        let daily = rows.iter().filter(charged);
        let scoped = daily
            .clone()
            .filter(|row| row.repository == self.repository());
        for (entries, scale) in [
            (daily.collect::<Vec<_>>(), 2u64),
            (scoped.collect::<Vec<_>>(), 1),
        ] {
            let mut attempts = u64::from(limits.max_attempts);
            let mut tokens = limits.max_tokens;
            let mut cost = limits.max_cost_microusd;
            for entry in entries {
                attempts += u64::from(entry.attempts) + u64::from(entry.in_flight);
                if entry.discovery.is_some() {
                    attempts += u64::from(entry.source_checks.unwrap_or(entry.limits.max_attempts));
                }
                tokens = tokens.saturating_add(entry.tokens.unwrap_or(entry.reserved_tokens));
                cost = cost.saturating_add(
                    entry
                        .cost_microusd
                        .map_or(entry.reserved_microusd, |amount| amount.max(0) as u64),
                );
            }
            if attempts > 64 * scale {
                return Err(Stop::AttemptLimit);
            }
            if tokens > 262_144 * scale {
                return Err(Stop::TokenLimit);
            }
            if cost > 4_000_000 * scale {
                return Err(Stop::SpendLimit);
            }
        }
        let id = platform::identifier("htr_").map_err(unavailable)?;
        let ticket = Ticket {
            _owner: owner,
            directory,
            id: id.clone(),
            cancellation: cancellation.clone(),
            start,
            deadline: start + Duration::from_millis(limits.max_latency_ms),
        };
        ticket.checkpoint()?;
        let row = Summary {
            id,
            repository: self.repository().to_owned(),
            task_id: self.id().to_owned(),
            held_out_id: self.held_out_id().to_owned(),
            snapshot: digest(self.revision()),
            graph_key: self.graph.clone(),
            model_key: String::new(),
            tool_key: String::new(),
            prior_revision: None,
            canary_revision: None,
            prior_changed_order: false,
            evidence_revision: None,
            decision: None,
            discovery,
            source_checks: None,
            cancellation_requested: false,
            recovered: false,
            limits,
            started_ms,
            finished_ms: None,
            stop: None,
            guidance: Vec::new(),
            proposals: Vec::new(),
            probes: Vec::new(),
            attempts: 0,
            tokens: Some(0),
            cost_microusd: Some(0),
            in_flight: 0,
            reserved_tokens: 0,
            reserved_microusd: 0,
            elapsed_ms: 0,
            depth: 0,
            max_in_flight: 0,
            held_out_fresh: !rows.iter().any(|r| {
                r.repository == self.repository()
                    && (r.attempts != 0 || r.in_flight != 0)
                    && [self.id(), self.held_out_id()]
                        .iter()
                        .any(|id| r.held_out_id == *id || r.task_id == *id)
            }),
            incumbent_retained: true,
            owner_key,
        };
        rows.push(row.clone());
        state.write(&ticket.directory)?;
        Ok((ticket, row))
    }
}
