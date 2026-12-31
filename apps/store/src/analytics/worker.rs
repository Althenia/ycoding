use super::{
    BATCH_SIZE, Cancellation, ColumnType, Command, Delivery, DeliveryTable, Error, Intent,
    IntentTable, MAINTENANCE_SLICE_BUDGET, Maintenance, Operation, Phase, Query,
    REBUILD_SLICE_PAGES, REPORT_BYTES, REPORT_ROWS, ROW_BYTES, ReportRows, Request, Source,
    SourceRow, identifier, state,
};
use super::{numeric, operations};
use crate::engine::SnapshotView;
use crate::{Snapshot, TableSpec};
use duckdb::types::Value;
use duckdb::{Appender, Connection, appender_params_from_iter, params_from_iter};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const REBUILD_COMMIT_SLICES: usize = 4;
const REBUILD_COMMIT_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct Options {
    pub(super) storage_bytes: u64,
    pub(super) operations: Option<operations::Identity>,
}

pub(super) fn validate_sources(sources: &[Source]) -> Result<(), Error> {
    let mut names = BTreeSet::new();
    if sources.is_empty() || sources.len() > 64 {
        return Err(Error::Configuration);
    }
    for source in sources {
        if !identifier(source.name)
            || source.name == "analytics_checkpoint"
            || !names.insert(source.name)
            || source.version == 0
            || source.columns.is_empty()
            || source.columns.len() > 64
        {
            return Err(Error::Configuration);
        }
        let mut columns = BTreeSet::from(["source_id", "scope", "source_version"]);
        for column in source.columns {
            if !identifier(column.name) || !columns.insert(column.name) {
                return Err(Error::Configuration);
            }
        }
    }
    Ok(())
}

pub(super) struct Inbox {
    pub(super) receiver: mpsc::Receiver<Command>,
    pub(super) shutdown: super::Shutdown,
}

pub(super) fn run(
    store: crate::Client,
    root: PathBuf,
    sources: &'static [Source],
    inbox: Inbox,
    wake_pending: std::sync::Arc<AtomicBool>,
    storage_exhausted: std::sync::Arc<AtomicBool>,
    mut options: Options,
) {
    let mut worker = Worker {
        schema: schema(sources),
        store,
        root,
        sources,
        connection: None,
        generation: None,
        progress: None,
        exhausted: None,
        staged: None,
        copied: None,
        compacted: None,
        storage_bytes: options.storage_bytes,
        #[cfg(test)]
        before_release: None,
        lease: None,
    };
    let mut watchdog = options
        .operations
        .as_ref()
        .and_then(|_| Watchdog::start().ok());
    if options.operations.is_some() {
        let _ = worker.ensure_root();
    }
    let mut operations_worker =
        options.start_operations(&worker, watchdog.as_ref(), &inbox.shutdown);
    while let Ok(command) = inbox.receiver.recv() {
        {
            let mut dispatch = inbox
                .shutdown
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if dispatch.sender.is_none() {
                break;
            }
            dispatch.active = Some(command.cancellation.clone());
        }
        let cancellation = &command.cancellation;
        let deadline = command.deadline;
        match command.request {
            Request::Operation(operation, reply) => {
                if matches!(&operation, Operation::Wake) {
                    wake_pending.store(false, Ordering::Release);
                }
                let updates_storage = matches!(
                    &operation,
                    Operation::Wake | Operation::Rebuild | Operation::Report(..)
                );
                let result = serve(
                    &mut worker,
                    &mut watchdog,
                    cancellation,
                    deadline,
                    |worker| worker.execute(operation, cancellation, deadline),
                );
                let querying = cancellation
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .querying;
                if updates_storage && (!querying || result.is_ok()) {
                    publish_storage(&storage_exhausted, &result);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Request::Maintain(reply) => {
                let result = serve(
                    &mut worker,
                    &mut watchdog,
                    cancellation,
                    deadline,
                    |worker| worker.maintain(cancellation, deadline),
                );
                if !matches!(result, Ok(Maintenance::Pending)) {
                    publish_storage(&storage_exhausted, &result);
                }
                let _ = reply.send(result);
            }
        }
        inbox
            .shutdown
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .active
            .take();
        if operations_worker.is_none() {
            operations_worker =
                options.start_operations(&worker, watchdog.as_ref(), &inbox.shutdown);
        }
    }
    drop(operations_worker);
}

impl Options {
    fn start_operations(
        &mut self,
        owner: &Worker,
        watchdog: Option<&Arc<Watchdog>>,
        shutdown: &super::Shutdown,
    ) -> Option<operations::Worker> {
        let lease = owner.lease.as_ref()?.clone();
        let watchdog = watchdog?.clone();
        let identity = self.operations.take()?;
        let worker = operations::Worker::start(
            owner.root.clone(),
            lease,
            self.storage_bytes,
            identity,
            watchdog,
        )
        .inspect_err(|error| tracing::error!(%error, "operational analytics failed to start"))
        .ok()?;
        let mut dispatch = shutdown.0.lock().unwrap_or_else(|error| error.into_inner());
        dispatch.sender.as_ref()?;
        dispatch.operations = Some(worker.stop.clone());
        Some(worker)
    }
}

fn publish_storage<T>(exhausted: &AtomicBool, result: &Result<T, Error>) {
    match result {
        Ok(_) => exhausted.store(false, Ordering::Release),
        Err(Error::StorageBudgetExceeded) => exhausted.store(true, Ordering::Release),
        Err(_) => {}
    }
}

fn serve<T>(
    worker: &mut Worker,
    watchdog: &mut Option<Arc<Watchdog>>,
    cancellation: &Cancellation,
    deadline: Instant,
    work: impl FnOnce(&mut Worker) -> Result<T, Error>,
) -> Result<T, Error> {
    let result = cancellation
        .enter(Phase::Worker, None, deadline)
        .and_then(|_| {
            if watchdog.is_none() {
                *watchdog = Some(Watchdog::start()?);
            }
            let guard = watchdog
                .as_ref()
                .ok_or(Error::Unavailable)?
                .arm(cancellation.clone(), deadline);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker.ensure_root()?;
                work(worker)
            }))
            .unwrap_or_else(|_| {
                worker.progress = None;
                Err(Error::Unavailable)
            });
            drop(guard);
            cancellation.check(deadline).and(result)
        });
    if let Err(error) = &result
        && !matches!(
            error,
            Error::Unavailable | Error::Preparation | Error::Busy | Error::Privacy
        )
    {
        worker.connection.take();
        worker.staged.take();
        worker.generation = None;
        if !matches!(error, Error::Cancelled) {
            worker.progress = None;
        }
    }
    cancellation.finish();
    result
}

struct Progress {
    captured: Delivery,
    connection: numeric::Native,
    committed: CopyCursor,
    pending: Option<CopyWindow>,
}

#[derive(Clone, Default)]
struct CopyCursor {
    source: usize,
    after: Option<Vec<u8>>,
}

impl CopyCursor {
    fn passed(&self, sources: &[Source], intent: &Intent) -> bool {
        sources
            .iter()
            .position(|source| source.name == intent.source)
            .is_none_or(|index| {
                index < self.source
                    || index == self.source
                        && self
                            .after
                            .as_ref()
                            .is_some_and(|after| intent.identity <= *after)
            })
    }
}

struct CopyWindow {
    cursor: CopyCursor,
    slices: usize,
    bytes: usize,
}

impl CopyWindow {
    fn fits_page(&self) -> bool {
        self.bytes <= REBUILD_COMMIT_BYTES - BATCH_SIZE * ROW_BYTES
    }
}

impl Progress {
    fn resumable(&self, current: &Delivery, metadata: &crate::Metadata) -> bool {
        current.valid
            && current.rebuilding
            && current.generation == self.captured.generation
            && current.identity == self.captured.identity
            && current.source_generation == self.captured.source_generation
            && current.matches(metadata)
    }

    fn copy_slice(
        &mut self,
        store: &crate::Client,
        sources: &[Source],
        schema: &[u8],
        cancellation: &Cancellation,
        deadline: Instant,
        yield_at: Instant,
    ) -> Result<bool, Error> {
        cancellation.attach(&self.connection);
        if self.committed.source == sources.len() {
            return Ok(true);
        }
        if self.pending.is_none() {
            cancellation.enter(Phase::RebuildBegin, None, deadline)?;
            self.connection.execute_batch("BEGIN TRANSACTION")?;
            self.pending = Some(CopyWindow {
                cursor: self.committed.clone(),
                slices: 0,
                bytes: 0,
            });
        }
        let window = self.pending.as_mut().ok_or(Error::Invalid)?;
        let mut pages = 0;
        let fits_slice = |pages, window: &CopyWindow| {
            pages < REBUILD_SLICE_PAGES
                && window.fits_page()
                && (pages == 0 || Instant::now() < yield_at)
        };
        while let Some(source) = sources.get(window.cursor.source) {
            if !fits_slice(pages, window) {
                break;
            }
            let mut ingress = None;
            while fits_slice(pages, window) {
                cancellation.enter(Phase::SourceRead, Some(source.name), deadline)?;
                let snapshot = store.snapshot()?;
                let rows = (source.page)(&snapshot, window.cursor.after.as_deref(), BATCH_SIZE)?;
                if rows.len() > BATCH_SIZE {
                    return Err(Error::Limit);
                }
                if rows.is_empty() {
                    window.cursor.source += 1;
                    window.cursor.after = None;
                    break;
                }
                pages += 1;
                cancellation.enter(Phase::SourceNormalize, Some(source.name), deadline)?;
                let mut batch = Vec::with_capacity(rows.len());
                for row in rows {
                    cancellation.check(deadline)?;
                    if window
                        .cursor
                        .after
                        .as_ref()
                        .is_some_and(|after| row.identity <= *after)
                    {
                        return Err(Error::Configuration);
                    }
                    let bytes = validate_row(source, &row)?;
                    window.cursor.after = Some(row.identity.clone());
                    if !(source.allowed)(&snapshot, &row.scope)? {
                        continue;
                    }
                    batch.push(values(row, self.captured.order));
                    window.bytes += bytes;
                }
                drop(snapshot);
                if batch.is_empty() {
                    continue;
                }
                cancellation.enter(Phase::SourceInsert, Some(source.name), deadline)?;
                let ingress = match &mut ingress {
                    Some(ingress) => ingress,
                    None => ingress.insert(Ingress::open(&self.connection, source, source.name)?),
                };
                for row in batch {
                    ingress.append(&row)?;
                }
            }
            if let Some(ingress) = ingress {
                cancellation.enter(Phase::SourceInsert, Some(source.name), deadline)?;
                ingress.finish()?;
            }
        }
        cancellation.check(deadline)?;
        window.slices += 1;
        let complete = window.cursor.source == sources.len();
        if complete || window.slices == REBUILD_COMMIT_SLICES || !window.fits_page() {
            cancellation.enter(Phase::RebuildCommit, None, deadline)?;
            if complete {
                write_checkpoint(&self.connection, &self.captured, schema)?;
            }
            cancellation.check(deadline)?;
            self.commit()?;
        }
        Ok(complete)
    }

    fn commit(&mut self) -> Result<(), Error> {
        if self.pending.is_some() {
            self.connection.execute_batch("COMMIT")?;
            self.committed = self.pending.take().ok_or(Error::Invalid)?.cursor;
        }
        Ok(())
    }
}

struct StagedReport {
    view: SnapshotView,
    reads: BTreeSet<&'static str>,
    names: Vec<&'static str>,
    schema: Vec<u8>,
    identity: [u8; 16],
    source_generation: u64,
    privacy: u64,
    order: u64,
    connection: numeric::Native,
}
impl StagedReport {
    fn matches(
        &self,
        view: &SnapshotView,
        names: &[&'static str],
        schema: &[u8],
        captured: &Delivery,
    ) -> bool {
        self.view.same_reads(view, &self.reads)
            && self.names == names
            && self.schema == schema
            && self.identity == captured.identity
            && self.source_generation == captured.source_generation
            && self.privacy == captured.privacy
            && self.order == captured.order
    }
}

const COMPACTION_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

struct Worker {
    store: crate::Client,
    root: PathBuf,
    sources: &'static [Source],
    schema: Vec<u8>,
    connection: Option<numeric::Native>,
    generation: Option<u64>,
    progress: Option<Progress>,
    exhausted: Option<Delivery>,
    staged: Option<StagedReport>,
    copied: Option<(u64, u64)>,
    compacted: Option<Instant>,
    storage_bytes: u64,
    #[cfg(test)]
    before_release: Option<Box<dyn FnOnce() + Send>>,
    lease: Option<Arc<std::fs::File>>,
}
impl Worker {
    fn ensure_root(&mut self) -> Result<(), Error> {
        let lease = self
            .lease
            .is_none()
            .then(|| lock_root(&self.root))
            .transpose()?;
        if self.connection.is_none() && self.progress.is_none() && self.staged.is_none() {
            cleanup_spill(&self.root)?;
        }
        if let Some(lease) = lease {
            self.lease = Some(Arc::new(lease));
        }
        Ok(())
    }

    fn execute(
        &mut self,
        operation: Operation,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<ReportRows, Error> {
        cancellation.check(deadline)?;
        match operation {
            Operation::SnapshotReport(captured, snapshot, names, queries) => {
                self.snapshot_report(captured, *snapshot, names, queries, cancellation, deadline)
            }
            Operation::Fence(captured) => {
                self.admit_snapshot_report(&captured)?;
                self.finish_snapshot_report(&captured, Vec::new())
            }
            Operation::Wake => {
                if self.read_state()?.pending_purge() {
                    self.maintain(cancellation, deadline)?;
                } else {
                    self.synchronize(cancellation, deadline)?;
                }
                Ok(Vec::new())
            }
            Operation::Rebuild => {
                {
                    let snapshot = self.store.snapshot()?;
                    if crate::resources::telemetry_erasure_owed(&snapshot)?
                        || crate::resources::telemetry_usage_cut(&snapshot)?.is_some()
                    {
                        return Err(Error::Privacy);
                    }
                }
                self.rebuild(cancellation, deadline)?;
                Ok(Vec::new())
            }
            Operation::Report(captured, queries) => {
                let current = self.read_state()?;
                if current.pending_purge() || current.privacy != captured.privacy {
                    return Err(Error::Privacy);
                }
                let active = self.synchronize(cancellation, deadline)?;
                if active.applied < captured.order {
                    return Err(Error::Invalid);
                }
                if active.pending_purge() || active.privacy != captured.privacy {
                    return Err(Error::Privacy);
                }
                let connection = self.connection.as_mut().ok_or(Error::Unavailable)?;
                cancellation.attach(connection);
                cancellation.querying();
                cancellation.check(deadline)?;
                let transaction = connection.transaction()?;
                let result = read_queries(&transaction, queries, cancellation, deadline)?;
                transaction.commit()?;
                cancellation.check(deadline)?;
                #[cfg(test)]
                if let Some(before_release) = self.before_release.take() {
                    before_release();
                }
                let current = self.read_state()?;
                if current.privacy != captured.privacy || current.pending_purge() {
                    return Err(Error::Privacy);
                }
                if !current.valid
                    || current.rebuilding
                    || current.generation != active.generation
                    || !current.matches(self.store.metadata())
                {
                    return Err(Error::Invalid);
                }
                Ok(result)
            }
        }
    }

    fn snapshot_report(
        &mut self,
        captured: Delivery,
        snapshot: Snapshot,
        names: &'static [&'static str],
        queries: Vec<Query>,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<ReportRows, Error> {
        let result =
            self.snapshot_report_staged(captured, snapshot, names, queries, cancellation, deadline);
        if result.is_err() {
            self.staged.take();
        }
        result
    }

    fn snapshot_report_staged(
        &mut self,
        captured: Delivery,
        snapshot: Snapshot,
        names: &'static [&'static str],
        queries: Vec<Query>,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<ReportRows, Error> {
        self.admit_snapshot_report(&captured)?;
        let mut seen = BTreeSet::new();
        let mut selected = Vec::with_capacity(names.len());
        for name in names {
            if !seen.insert(name) {
                return Err(Error::Configuration);
            }
            selected.push(
                self.sources
                    .iter()
                    .find(|source| source.name == *name)
                    .ok_or(Error::Configuration)?,
            );
        }
        let selected_schema = schema_of(&selected);
        let view = snapshot.view().cloned();
        if let Some(view) = &view
            && self
                .staged
                .as_ref()
                .is_some_and(|staged| staged.matches(view, names, &selected_schema, &captured))
        {
            drop(snapshot);
            let result = {
                let staged = self.staged.as_mut().ok_or(Error::Unavailable)?;
                cancellation.attach(&staged.connection);
                cancellation.querying();
                cancellation.check(deadline)?;
                let transaction = staged.connection.transaction()?;
                let result = read_queries(&transaction, queries, cancellation, deadline)?;
                transaction.commit()?;
                result
            };
            cancellation.check(deadline)?;
            return self.finish_snapshot_report(&captured, result);
        }
        self.staged.take();
        let mut connection = numeric::open(&self.root, None, self.storage_bytes)?;
        cancellation.attach(&connection);
        cancellation.querying();
        snapshot.reset_reads();
        {
            let transaction = connection.transaction()?;
            for (name, source) in names.iter().zip(&selected) {
                let table = format!("report_{name}");
                create_source(&transaction, source, &table, true)?;
                let mut after = None::<Vec<u8>>;
                loop {
                    cancellation.check(deadline)?;
                    let rows = (source.page)(&snapshot, after.as_deref(), BATCH_SIZE)?;
                    if rows.len() > BATCH_SIZE {
                        return Err(Error::Limit);
                    }
                    if rows.is_empty() {
                        break;
                    }
                    let mut batch = Vec::with_capacity(rows.len());
                    for row in rows {
                        if after.as_ref().is_some_and(|after| row.identity <= *after) {
                            return Err(Error::Configuration);
                        }
                        validate_row(source, &row)?;
                        after = Some(row.identity.clone());
                        if !(source.allowed)(&snapshot, &row.scope)? {
                            continue;
                        }
                        batch.push(values(row, captured.order));
                    }
                    insert_rows(&transaction, source, &table, &batch)?;
                    std::thread::yield_now();
                }
            }
            cancellation.check(deadline)?;
            transaction.commit()?;
        }
        let reads = snapshot.reads();
        drop(snapshot);
        let result = {
            let transaction = connection.transaction()?;
            let result = read_queries(&transaction, queries, cancellation, deadline)?;
            transaction.commit()?;
            result
        };
        cancellation.check(deadline)?;
        let result = self.finish_snapshot_report(&captured, result)?;
        if let Some(view) = view {
            self.staged = Some(StagedReport {
                view,
                reads,
                names: names.to_vec(),
                schema: selected_schema,
                identity: captured.identity,
                source_generation: captured.source_generation,
                privacy: captured.privacy,
                order: captured.order,
                connection,
            });
        }
        Ok(result)
    }

    fn admit_snapshot_report(&self, captured: &Delivery) -> Result<(), Error> {
        let current = self.read_state()?;
        if current.pending_purge() || current.privacy != captured.privacy {
            return Err(Error::Privacy);
        }
        private_root(&self.root)
    }

    fn finish_snapshot_report(
        &self,
        captured: &Delivery,
        result: ReportRows,
    ) -> Result<ReportRows, Error> {
        let current = self.read_state()?;
        if current.pending_purge() || current.privacy != captured.privacy {
            return Err(Error::Privacy);
        }
        if !current.matches(self.store.metadata()) {
            return Err(Error::Invalid);
        }
        Ok(result)
    }

    fn read_state(&self) -> Result<Delivery, Error> {
        Ok(self
            .store
            .snapshot()?
            .get::<DeliveryTable>(&[])?
            .unwrap_or_else(|| Delivery::initial(self.store.metadata())))
    }

    fn synchronize(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Delivery, Error> {
        match self.synchronize_existing(cancellation, deadline)? {
            Some(active) => Ok(active),
            None => self.rebuild(cancellation, deadline),
        }
    }

    fn synchronize_existing(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Option<Delivery>, Error> {
        cancellation.enter(Phase::SynchronizeRead, None, deadline)?;
        private_root(&self.root)?;
        let snapshot = self.store.snapshot()?;
        let captured = snapshot
            .get::<DeliveryTable>(&[])?
            .unwrap_or_else(|| Delivery::initial(self.store.metadata()));
        if !captured.valid || captured.rebuilding || !captured.matches(self.store.metadata()) {
            return Ok(None);
        }
        if self.generation != Some(captured.generation) {
            cancellation.enter(Phase::SynchronizeOpen, None, deadline)?;
            self.connection.take();
            cleanup(&self.root, Some(&filename(&captured)))?;
            self.connection = match open(&self.root, &captured, self.storage_bytes) {
                Ok(connection) => Some(connection),
                Err(error @ Error::StorageBudgetExceeded) => return Err(error),
                Err(_) => None,
            };
            self.generation = self.connection.as_ref().map(|_| captured.generation);
        }
        let checkpoint = self
            .connection
            .as_ref()
            .and_then(|connection| checkpoint(connection).ok());
        let compatible = checkpoint.as_ref().is_some_and(|checkpoint| {
            checkpoint.matches(&captured, &self.schema)
                && checkpoint.order >= captured.applied
                && checkpoint.order <= captured.order
        });
        if !compatible {
            return Ok(None);
        }
        let checkpoint = checkpoint.ok_or(Error::Invalid)?;
        let intents = snapshot.scan::<IntentTable>(
            Bound::Unbounded,
            Bound::Unbounded,
            super::INTENT_LIMIT + 1,
        )?;
        if !complete_boundary(&captured, &intents)?
            || (checkpoint.order < captured.order
                && !intents.iter().any(|intent| intent.order == captured.order))
        {
            return Ok(None);
        }
        drop(snapshot);
        let connection = self.connection.as_mut().ok_or(Error::Unavailable)?;
        cancellation.attach(connection);
        if checkpoint.order < captured.order {
            cancellation.enter(Phase::SynchronizeApply, None, deadline)?;
            apply(
                connection,
                &self.store,
                &intents,
                self.sources,
                &captured,
                &self.schema,
                (cancellation, deadline),
            )?;
        }
        cancellation.check(deadline)?;
        if captured.applied != captured.order || !intents.is_empty() {
            cancellation.enter(Phase::SynchronizeAcknowledge, None, deadline)?;
            acknowledge(&self.store, &captured, intents, false, deadline)?;
        }
        cancellation.enter(Phase::SynchronizeRead, None, deadline)?;
        self.read_state().map(Some)
    }

    fn maintain(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Maintenance, Error> {
        cancellation.enter(Phase::UsageBackfill, None, deadline)?;
        let through = {
            let snapshot = self.store.snapshot()?;
            if crate::resources::telemetry_erasure_owed(&snapshot)? {
                return Ok(Maintenance::Complete);
            }
            crate::resources::telemetry_usage_cut(&snapshot)?
        };
        if (through.is_some()
            || self
                .sources
                .iter()
                .any(|source| source.name == "usage_cell_backfill"))
            && !crate::usage_cells::maintain(&self.store)?
        {
            return Ok(Maintenance::Pending);
        }
        if let Some(through) = through
            && crate::usage_cells::consume(&self.store)?.position.cursor < through
        {
            return Ok(Maintenance::Pending);
        }
        let active = match self.synchronize_existing(cancellation, deadline)? {
            Some(active) => active,
            None => {
                let yield_at = maintenance_yield_at(Instant::now(), deadline);
                match self.rebuild_slice(cancellation, deadline, yield_at)? {
                    Some(active) => active,
                    None => return Ok(Maintenance::Pending),
                }
            }
        };
        let copied = self.copied == Some((active.generation, active.privacy));
        if active.pending_purge() || (active.owes_compaction() && copied) {
            self.finish_purge(cancellation, deadline, through)?;
        } else if active.owes_compaction()
            && self
                .compacted
                .is_none_or(|at| at.elapsed() >= COMPACTION_INTERVAL)
        {
            self.compacted = Some(Instant::now());
            self.start_rebuild(cancellation, deadline)?;
            return Ok(Maintenance::Pending);
        } else {
            cancellation.enter(Phase::RebuildCleanup, None, deadline)?;
            cleanup(&self.root, Some(&filename(&active)))?;
        }
        Ok(Maintenance::Complete)
    }

    fn rebuild(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Delivery, Error> {
        loop {
            if let Some(active) = self.rebuild_slice(cancellation, deadline, deadline)? {
                return Ok(active);
            }
        }
    }

    fn rebuild_slice(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
        yield_at: Instant,
    ) -> Result<Option<Delivery>, Error> {
        cancellation.enter(Phase::DeliveryRead, None, deadline)?;
        private_root(&self.root)?;
        let current = self.read_state()?;
        let metadata = self.store.metadata();
        let resumable = self
            .progress
            .as_ref()
            .is_some_and(|progress| progress.resumable(&current, metadata));
        if !resumable && let Some(progress) = &self.progress {
            tracing::warn!(
                invalidated = !current.valid,
                privacy_moved = current.privacy != progress.captured.privacy,
                queued = current.intents,
                "analytics rebuild restarted"
            );
        }
        if !resumable
            && self.exhausted.as_ref().is_some_and(|failed| {
                current.rebuilding
                    && current.generation == failed.generation
                    && current.privacy == failed.privacy
                    && current.matches(metadata)
            })
        {
            return Err(Error::StorageBudgetExceeded);
        }
        let result = (|| {
            if !resumable {
                self.start_rebuild(cancellation, deadline)?;
            }
            if !self.copy_slice(cancellation, deadline, yield_at)? {
                self.drain_intents(cancellation, deadline)?;
                return Ok(None);
            }
            self.activate(cancellation, deadline).map(Some)
        })();
        match &result {
            Ok(Some(_)) => self.exhausted = None,
            Err(Error::StorageBudgetExceeded) => self.exhausted = Some(self.read_state()?),
            _ => {}
        }
        result
    }

    fn start_rebuild(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<(), Error> {
        self.progress = None;
        self.connection.take();
        self.staged.take();
        self.generation = None;
        cancellation.enter(Phase::RebuildInvalidate, None, deadline)?;
        settle(
            self.store.submit_background(move |tx| {
                let mut current = state::current(tx)?;
                current.valid = false;
                tx.put::<DeliveryTable>(&current)
            })?,
            deadline,
        )?;
        loop {
            cancellation.enter(Phase::IntentPrune, None, deadline)?;
            let removed = settle(
                self.store.submit_background(|tx| {
                    let intents =
                        tx.scan::<IntentTable>(Bound::Unbounded, Bound::Unbounded, BATCH_SIZE)?;
                    for intent in &intents {
                        tx.delete::<IntentTable>(&IntentTable::primary_key(intent))?;
                    }
                    let mut current = tx
                        .get::<DeliveryTable>(&[])?
                        .ok_or(crate::Error::Incompatible("missing analytics delivery"))?;
                    current.intents = current
                        .intents
                        .checked_sub(intents.len())
                        .ok_or(crate::Error::Incompatible("analytics intent accounting"))?;
                    let bytes = intents
                        .iter()
                        .map(Intent::entry_bytes)
                        .collect::<Result<Vec<_>, _>>()?
                        .iter()
                        .sum::<usize>();
                    current.bytes = current
                        .bytes
                        .checked_sub(bytes)
                        .ok_or(crate::Error::Incompatible("analytics intent accounting"))?;
                    tx.put::<DeliveryTable>(&current)?;
                    Ok(intents.len())
                })?,
                deadline,
            )?;
            if removed == 0 {
                break;
            }
        }
        cancellation.enter(Phase::RebuildCleanup, None, deadline)?;
        cleanup(&self.root, None)?;
        cleanup_spill(&self.root)?;
        cancellation.enter(Phase::GenerationCapture, None, deadline)?;
        let captured = settle(
            self.store.submit_background(move |tx| {
                let mut current = state::current(tx)?;
                current.generation = state::increment(current.generation)?;
                current.applied = 0;
                current.valid = true;
                current.rebuilding = true;
                current.intents = 0;
                current.bytes = 0;
                tx.put::<DeliveryTable>(&current)?;
                Ok(current)
            })?,
            deadline,
        )?;
        cancellation.enter(Phase::ConnectionOpen, None, deadline)?;
        let connection = open(&self.root, &captured, self.storage_bytes)?;
        cancellation.attach(&connection);
        cancellation.enter(Phase::SchemaCreate, None, deadline)?;
        create(&connection, self.sources)?;
        self.progress = Some(Progress {
            captured,
            connection,
            committed: CopyCursor::default(),
            pending: None,
        });
        Ok(())
    }

    fn copy_slice(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
        yield_at: Instant,
    ) -> Result<bool, Error> {
        let progress = self.progress.as_mut().ok_or(Error::Unavailable)?;
        let result = progress.copy_slice(
            &self.store,
            self.sources,
            &self.schema,
            cancellation,
            deadline,
            yield_at,
        );
        if result.is_err()
            && progress.pending.take().is_some()
            && progress.connection.execute_batch("ROLLBACK").is_err()
        {
            self.progress = None;
        }
        result
    }

    fn drain_intents(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<(), Error> {
        let waiting = self.read_state()?;
        if waiting.intents < super::INTENT_LIMIT / 2 && waiting.bytes < super::INTENT_BYTES / 2 {
            return Ok(());
        }
        let progress = self.progress.as_mut().ok_or(Error::Unavailable)?;
        cancellation.enter(Phase::RebuildCommit, None, deadline)?;
        if let Err(error) = progress.commit() {
            self.progress = None;
            return Err(error);
        }
        cancellation.enter(Phase::ActivationRead, None, deadline)?;
        let snapshot = self.store.snapshot()?;
        let current = snapshot.get::<DeliveryTable>(&[])?.ok_or(Error::Invalid)?;
        if !progress.resumable(&current, self.store.metadata()) {
            return Ok(());
        }
        let intents = snapshot.scan::<IntentTable>(
            Bound::Unbounded,
            Bound::Unbounded,
            super::INTENT_LIMIT + 1,
        )?;
        if !complete_boundary(&current, &intents)? {
            return Err(Error::Invalid);
        }
        drop(snapshot);
        let passed = intents
            .iter()
            .filter(|intent| progress.committed.passed(self.sources, intent))
            .cloned()
            .collect::<Vec<_>>();
        cancellation.enter(Phase::ActivationApply, None, deadline)?;
        apply(
            &mut progress.connection,
            &self.store,
            &passed,
            self.sources,
            &current,
            &self.schema,
            (cancellation, deadline),
        )?;
        progress.captured.order = current.order;
        cancellation.enter(Phase::ActivationAcknowledge, None, deadline)?;
        match acknowledge(&self.store, &current, intents, false, deadline) {
            Err(Error::Invalid) => Ok(()),
            result => result,
        }
    }

    fn activate(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Delivery, Error> {
        let generation = self
            .progress
            .as_ref()
            .ok_or(Error::Unavailable)?
            .captured
            .generation;
        cancellation.enter(Phase::ActivationRead, None, deadline)?;
        let snapshot = self.store.snapshot()?;
        let current = snapshot.get::<DeliveryTable>(&[])?.ok_or(Error::Invalid)?;
        if !current.valid
            || current.generation != generation
            || !current.matches(self.store.metadata())
        {
            return Err(Error::Invalid);
        }
        let intents = snapshot.scan::<IntentTable>(
            Bound::Unbounded,
            Bound::Unbounded,
            super::INTENT_LIMIT + 1,
        )?;
        if !complete_boundary(&current, &intents)? {
            return Err(Error::Invalid);
        }
        drop(snapshot);
        let progress = self.progress.as_mut().ok_or(Error::Unavailable)?;
        let native = checkpoint(&progress.connection)?;
        if !native.matches(&current, &self.schema) || native.order > current.order {
            return Err(Error::Invalid);
        }
        if native.order < current.order {
            if !intents.iter().any(|intent| intent.order == current.order) {
                return Err(Error::Invalid);
            }
            cancellation.enter(Phase::ActivationApply, None, deadline)?;
            apply(
                &mut progress.connection,
                &self.store,
                &intents,
                self.sources,
                &current,
                &self.schema,
                (cancellation, deadline),
            )?;
        }
        cancellation.enter(Phase::ActivationCheckpoint, None, deadline)?;
        #[cfg(test)]
        tests::arm_checkpoint_crash(true);
        let checkpoint = progress.connection.execute_batch("CHECKPOINT");
        #[cfg(test)]
        tests::arm_checkpoint_crash(false);
        checkpoint?;
        cancellation.enter(Phase::ActivationAcknowledge, None, deadline)?;
        acknowledge(&self.store, &current, intents, true, deadline)?;
        let progress = self.progress.take().ok_or(Error::Unavailable)?;
        self.copied = Some((generation, progress.captured.privacy));
        self.connection = Some(progress.connection);
        self.generation = Some(generation);
        cancellation.enter(Phase::RebuildCleanup, None, deadline)?;
        cleanup(&self.root, Some(&filename(&current)))?;
        cancellation.enter(Phase::DeliveryRead, None, deadline)?;
        self.read_state()
    }

    fn finish_purge(
        &mut self,
        cancellation: &Cancellation,
        deadline: Instant,
        through: Option<i64>,
    ) -> Result<(), Error> {
        cancellation.check(deadline)?;
        self.staged.take();
        let active = self.read_state()?;
        if !active.valid || active.rebuilding {
            return Err(Error::Invalid);
        }
        cancellation.enter(Phase::PurgeCleanup, None, deadline)?;
        cleanup(&self.root, Some(&filename(&active)))?;
        cancellation.enter(Phase::PurgeAcknowledge, None, deadline)?;
        let generation = active.generation;
        let privacy = active.privacy;
        let copied = self.copied == Some((generation, privacy));
        let cleared = settle(
            self.store.submit_background(move |tx| {
                let mut current = tx
                    .get::<DeliveryTable>(&[])?
                    .ok_or(crate::Error::Incompatible("missing analytics delivery"))?;
                if !current.valid
                    || current.rebuilding
                    || current.generation != generation
                    || current.privacy != privacy
                    || !crate::resources::acknowledge_telemetry_purge(tx, through)?
                {
                    return Ok(false);
                }
                current.finish_purge(copied);
                tx.put::<DeliveryTable>(&current)?;
                Ok(true)
            })?,
            deadline,
        )?;
        if !cleared {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

fn maintenance_yield_at(now: Instant, deadline: Instant) -> Instant {
    let remaining = deadline.saturating_duration_since(now);
    now + (remaining / 2).min(MAINTENANCE_SLICE_BUDGET)
}

fn complete_boundary(state: &Delivery, intents: &[Intent]) -> Result<bool, Error> {
    let bytes = intents
        .iter()
        .map(Intent::entry_bytes)
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .sum::<usize>();
    Ok(intents.len() == state.intents
        && bytes == state.bytes
        && intents.iter().all(|intent| {
            intent.generation == state.generation
                && intent.order <= state.order
                && intent.order > state.applied
        }))
}

fn acknowledge(
    store: &crate::Client,
    captured: &Delivery,
    intents: Vec<Intent>,
    activate: bool,
    deadline: Instant,
) -> Result<(), Error> {
    let captured = captured.clone();
    let result = settle(
        store.submit_background(move |tx| {
            let mut current = tx
                .get::<DeliveryTable>(&[])?
                .ok_or(crate::Error::Incompatible("missing analytics delivery"))?;
            if !current.valid
                || current.generation != captured.generation
                || current.identity != captured.identity
                || current.source_generation != captured.source_generation
            {
                return Ok(None);
            }
            for intent in intents {
                let key = IntentTable::primary_key(&intent);
                if tx.get::<IntentTable>(&key)?.as_ref() != Some(&intent) {
                    continue;
                }
                tx.delete::<IntentTable>(&key)?;
                current.intents = current
                    .intents
                    .checked_sub(1)
                    .ok_or(crate::Error::Incompatible("analytics intent accounting"))?;
                current.bytes = current
                    .bytes
                    .checked_sub(intent.entry_bytes()?)
                    .ok_or(crate::Error::Incompatible("analytics intent accounting"))?;
            }
            current.applied = current.applied.max(captured.order);
            if activate {
                current.rebuilding = false;
            }
            tx.put::<DeliveryTable>(&current)?;
            Ok(Some(()))
        })?,
        deadline,
    )?;
    result.ok_or(Error::Invalid)
}

fn settle<R>(receipt: crate::Receipt<R>, deadline: Instant) -> Result<R, Error> {
    match receipt.wait_timeout(deadline.saturating_duration_since(Instant::now())) {
        Some(result) => result.map_err(Error::from),
        None => Err(Error::Deadline),
    }
}

type Batch = (Vec<Vec<Value>>, BTreeSet<Vec<u8>>);

fn load_batch(
    store: &crate::Client,
    source: &Source,
    intents: &[&Intent],
    control: (&Cancellation, Instant),
) -> Result<Batch, Error> {
    let (cancellation, deadline) = control;
    let snapshot = store.snapshot()?;
    let mut rows = Vec::new();
    let mut unreadable = BTreeSet::new();
    for intent in intents {
        cancellation.check(deadline)?;
        let row = if intent.delete {
            None
        } else {
            match (source.load)(&snapshot, &intent.identity) {
                Ok(row) => row,
                Err(error) if !error.stops_start() => {
                    super::reports::passed_over(source.name);
                    unreadable.insert(intent.identity.clone());
                    None
                }
                Err(error) => return Err(error.into()),
            }
        };
        let allowed = row
            .as_ref()
            .map(|row| (source.allowed)(&snapshot, &row.scope))
            .transpose()?
            .unwrap_or(false);
        if !allowed {
            continue;
        }
        let row = row.ok_or(Error::Configuration)?;
        validate_row(source, &row)?;
        if row.identity != intent.identity {
            return Err(Error::Configuration);
        }
        rows.push(values(row, intent.order));
    }
    Ok((rows, unreadable))
}

fn apply(
    connection: &mut Connection,
    store: &crate::Client,
    intents: &[Intent],
    sources: &[Source],
    captured: &Delivery,
    schema: &[u8],
    control: (&Cancellation, Instant),
) -> Result<(), Error> {
    let (cancellation, deadline) = control;
    if intents
        .iter()
        .any(|intent| !sources.iter().any(|source| source.name == intent.source))
    {
        return Err(Error::Configuration);
    }
    let transaction = connection.transaction()?;
    for source in sources {
        let changed = intents
            .iter()
            .filter(|intent| intent.source == source.name)
            .collect::<Vec<_>>();
        for batch in changed.chunks(BATCH_SIZE) {
            let (rows, unreadable) = load_batch(store, source, batch, control)?;
            cancellation.check(deadline)?;
            let replaced = batch
                .iter()
                .filter(|intent| !unreadable.contains(&intent.identity))
                .collect::<Vec<_>>();
            if !replaced.is_empty() {
                let placeholders = vec!["?"; replaced.len()].join(",");
                transaction
                    .execute(
                        &format!(
                            "DELETE FROM {} WHERE source_id IN ({placeholders})",
                            source.name
                        ),
                        params_from_iter(replaced.iter().map(|intent| &intent.identity)),
                    )
                    .map_err(|error| source_error(source.name, "batch delete", error))?;
            }
            insert_rows(&transaction, source, source.name, &rows)?;
        }
    }
    write_checkpoint(&transaction, captured, schema)?;
    cancellation.check(deadline)?;
    transaction.commit()?;
    Ok(())
}

fn source_error(source: &str, operation: &str, error: duckdb::Error) -> Error {
    match error {
        duckdb::Error::DuckDBFailure(code, Some(message)) => {
            Error::from(duckdb::Error::DuckDBFailure(
                code,
                Some(format!(
                    "Analytics source {source} ({operation}): {message}"
                )),
            ))
        }
        error => Error::from(error),
    }
}

fn values(row: SourceRow, version: u64) -> Vec<Value> {
    let mut values = Vec::with_capacity(row.values.len() + 3);
    values.extend([
        Value::Blob(row.identity),
        Value::Blob(row.scope),
        Value::UBigInt(version),
    ]);
    values.extend(row.values);
    values
}
fn validate_row(source: &Source, row: &SourceRow) -> Result<usize, Error> {
    let bytes =
        row.identity.len() + row.scope.len() + row.values.iter().map(value_bytes).sum::<usize>();
    if row.values.len() != source.columns.len() || bytes > ROW_BYTES {
        return Err(Error::Limit);
    }
    for (column, value) in source.columns.iter().zip(&row.values) {
        let accepted = matches!(
            (column.kind, value),
            (_, Value::Null)
                | (ColumnType::Boolean, Value::Boolean(_))
                | (ColumnType::Integer, Value::BigInt(_))
                | (ColumnType::Unsigned, Value::UBigInt(_))
                | (ColumnType::Double, Value::Double(_))
                | (ColumnType::Decimal, Value::Blob(_))
                | (ColumnType::Text, Value::Text(_))
        );
        if !accepted {
            return Err(Error::Configuration);
        }
        if let (ColumnType::Decimal, Value::Blob(value)) = (column.kind, value) {
            crate::Decimal::from_bytes(value).map_err(|_| Error::Configuration)?;
        }
    }
    Ok(bytes)
}
fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Text(value) | Value::Enum(value) => value.len(),
        Value::Blob(value) | Value::Geometry(value) => value.len(),
        Value::List(values) | Value::Array(values) => values.iter().map(value_bytes).sum(),
        _ => 32,
    }
}
pub(super) fn scalar_bytes(value: &Value) -> Result<usize, Error> {
    match value {
        Value::List(_) | Value::Array(_) | Value::Struct(_) | Value::Map(_) | Value::Union(_) => {
            Err(Error::Configuration)
        }
        _ => Ok(value_bytes(value)),
    }
}

fn read_queries(
    connection: &Connection,
    queries: Vec<Query>,
    cancellation: &Cancellation,
    deadline: Instant,
) -> Result<ReportRows, Error> {
    let mut count = 0;
    let mut bytes = 0;
    queries
        .into_iter()
        .map(|query| {
            cancellation.check(deadline)?;
            let sql = format!(
                "SELECT * FROM ({}) AS analytics_report LIMIT {}",
                query.sql,
                query.max_rows + 1
            );
            let mut statement = connection.prepare(&sql)?;
            let mut rows = statement.query(params_from_iter(query.parameters))?;
            let columns = rows.as_ref().ok_or(Error::Configuration)?.column_count();
            if columns > 64 {
                return Err(Error::Limit);
            }
            let mut result = Vec::new();
            while let Some(row) = rows.next()? {
                cancellation.check(deadline)?;
                let values = (0..columns)
                    .map(|column| row.get::<_, Value>(column))
                    .collect::<Result<Vec<_>, _>>()?;
                count += 1;
                bytes += values
                    .iter()
                    .map(scalar_bytes)
                    .collect::<Result<Vec<_>, _>>()?
                    .iter()
                    .sum::<usize>();
                if result.len() == query.max_rows || count > REPORT_ROWS || bytes > REPORT_BYTES {
                    return Err(Error::Limit);
                }
                result.push(values);
            }
            Ok(result)
        })
        .collect()
}

fn insert_rows(
    connection: &Connection,
    source: &Source,
    name: &str,
    rows: &[Vec<Value>],
) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut ingress = Ingress::open(connection, source, name)?;
    for row in rows {
        ingress.append(row)?;
    }
    ingress.finish()
}

struct Ingress<'a> {
    connection: &'a Connection,
    source: &'static str,
    target: &'a str,
    input: String,
    appender: Appender<'a>,
}

impl<'a> Ingress<'a> {
    fn open(connection: &'a Connection, source: &Source, target: &'a str) -> Result<Self, Error> {
        let input = format!("_ingress_{target}");
        let columns = columns(source, "BLOB");
        connection.execute_batch(&format!(
            "CREATE TEMP TABLE {input}(source_id BLOB,scope BLOB,source_version UBIGINT,{columns})"
        ))?;
        let appender = connection.appender(&input)?;
        Ok(Self {
            connection,
            source: source.name,
            target,
            input,
            appender,
        })
    }

    fn append(&mut self, row: &[Value]) -> Result<(), Error> {
        #[cfg(test)]
        tests::inserting();
        self.appender
            .append_row(appender_params_from_iter(row.iter()))
            .map_err(|error| source_error(self.source, "input append", error))
    }

    fn finish(mut self) -> Result<(), Error> {
        self.appender
            .flush()
            .map_err(|error| source_error(self.source, "input flush", error))?;
        drop(self.appender);
        self.connection
            .execute_batch(&format!(
                "INSERT INTO {} SELECT * FROM {}; DROP TABLE {}",
                self.target, self.input, self.input
            ))
            .map_err(|error| source_error(self.source, "batch insert", error))?;
        Ok(())
    }
}

fn create(connection: &Connection, sources: &[Source]) -> Result<(), Error> {
    connection.execute_batch("CREATE TABLE analytics_checkpoint(singleton BOOLEAN PRIMARY KEY, identity BLOB NOT NULL, source_generation UBIGINT NOT NULL, generation UBIGINT NOT NULL, source_order UBIGINT NOT NULL, schema BLOB NOT NULL)")?;
    for source in sources {
        create_source(connection, source, source.name, false)?;
    }
    Ok(())
}

fn create_source(
    connection: &Connection,
    source: &Source,
    name: &str,
    temporary: bool,
) -> Result<(), Error> {
    let columns = columns(source, "ycoding_decimal");
    connection.execute_batch(&format!("CREATE {} TABLE {name}(source_id BLOB PRIMARY KEY, scope BLOB NOT NULL, source_version UBIGINT NOT NULL,{columns})", if temporary { "TEMP" } else { "" }))?;
    Ok(())
}

fn columns(source: &Source, decimal: &str) -> String {
    source
        .columns
        .iter()
        .map(|column| {
            format!(
                "{} {}",
                column.name,
                match column.kind {
                    ColumnType::Boolean => "BOOLEAN",
                    ColumnType::Integer => "BIGINT",
                    ColumnType::Unsigned => "UBIGINT",
                    ColumnType::Double => "DOUBLE",
                    ColumnType::Decimal => decimal,
                    ColumnType::Text => "VARCHAR",
                }
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}
fn schema(sources: &[Source]) -> Vec<u8> {
    schema_of(&sources.iter().collect::<Vec<_>>())
}
fn schema_of(sources: &[&Source]) -> Vec<u8> {
    sources
        .iter()
        .flat_map(|source| {
            let mut bytes = source.name.as_bytes().to_vec();
            bytes.push(0);
            bytes.extend(source.version.to_be_bytes());
            for column in source.columns {
                bytes.extend(column.name.as_bytes());
                bytes.push(0);
                bytes.push(column.kind as u8);
            }
            bytes
        })
        .collect()
}
struct Checkpoint {
    identity: Vec<u8>,
    source_generation: u64,
    generation: u64,
    order: u64,
    schema: Vec<u8>,
}
impl Checkpoint {
    fn matches(&self, state: &Delivery, schema: &[u8]) -> bool {
        self.identity == state.identity
            && self.source_generation == state.source_generation
            && self.generation == state.generation
            && self.schema == schema
    }
}
fn checkpoint(connection: &Connection) -> Result<Checkpoint, Error> {
    Ok(connection.query_row("SELECT identity, source_generation, generation, source_order, schema FROM analytics_checkpoint WHERE singleton", [], |row| Ok(Checkpoint { identity: row.get(0)?, source_generation: row.get(1)?, generation: row.get(2)?, order: row.get(3)?, schema: row.get(4)? }))?)
}
fn write_checkpoint(connection: &Connection, state: &Delivery, schema: &[u8]) -> Result<(), Error> {
    connection.execute(
        "INSERT OR REPLACE INTO analytics_checkpoint VALUES (true,?,?,?,?,?)",
        params_from_iter([
            Value::Blob(state.identity.to_vec()),
            Value::UBigInt(state.source_generation),
            Value::UBigInt(state.generation),
            Value::UBigInt(state.order),
            Value::Blob(schema.to_vec()),
        ]),
    )?;
    Ok(())
}

fn filename(state: &Delivery) -> String {
    let identity = state
        .identity
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!(
        "generation-{identity}-{}-{}.duckdb",
        state.source_generation, state.generation
    )
}
const ROOT_LOCK: &str = ".owner.lock";

fn lock_root(root: &Path) -> Result<std::fs::File, Error> {
    private_root(root)?;
    let path = root.join(ROOT_LOCK);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != 0 {
        return Err(Error::Configuration);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(Error::Configuration);
        }
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::Busy),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RootStamp {
    dev: u64,
    ino: u64,
    mode: u32,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

#[cfg(not(unix))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RootStamp {
    modified: SystemTime,
    len: u64,
}

fn root_metadata_valid(metadata: &std::fs::Metadata) -> bool {
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (metadata.permissions().mode() & 0o777) == 0o700
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn root_stamp(metadata: &std::fs::Metadata) -> Option<RootStamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(RootStamp {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mode: metadata.mode(),
            len: metadata.len(),
            mtime: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
            ctime: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(RootStamp {
            modified: metadata.modified().ok()?,
            len: metadata.len(),
        })
    }
}

pub(super) fn verify_root_cached(
    root: &Path,
    cache: &Mutex<Option<RootStamp>>,
) -> Result<(), Error> {
    if let Ok(metadata) = std::fs::symlink_metadata(root)
        && root_metadata_valid(&metadata)
        && let Some(stamp) = root_stamp(&metadata)
        && cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|cached| cached == stamp)
    {
        return Ok(());
    }
    *cache.lock().unwrap_or_else(|error| error.into_inner()) = None;
    private_root(root)?;
    if let Ok(metadata) = std::fs::symlink_metadata(root)
        && root_metadata_valid(&metadata)
        && metadata
            .modified()
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= Duration::from_secs(1))
        && let Some(stamp) = root_stamp(&metadata)
    {
        *cache.lock().unwrap_or_else(|error| error.into_inner()) = Some(stamp);
    }
    Ok(())
}

pub(super) fn private_root(root: &Path) -> Result<(), Error> {
    let needs_chmod = match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                (metadata.permissions().mode() & 0o777) != 0o700
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        Ok(_) => return Err(Error::Configuration),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::create_dir(root) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let metadata = std::fs::symlink_metadata(root)?;
                    if !metadata.is_dir() || metadata.file_type().is_symlink() {
                        return Err(Error::Configuration);
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        (metadata.permissions().mode() & 0o777) != 0o700
                    }
                    #[cfg(not(unix))]
                    {
                        false
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    if needs_chmod {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = needs_chmod;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::Configuration)?;
        let kind = entry.file_type()?;
        if kind.is_symlink()
            || (name != "spill"
                && (!kind.is_file()
                    || (name != ROOT_LOCK && !owned_file(&name) && !owned_operations_file(&name))))
            || (name == "spill" && !kind.is_dir())
        {
            return Err(Error::Configuration);
        }
    }
    Ok(())
}

fn owned_operations_file(name: &str) -> bool {
    name.strip_prefix(operations::FILENAME)
        .is_some_and(|suffix| matches!(suffix, "" | ".wal" | ".wal.checkpoint" | ".wal.recovery"))
}
fn owned_file(name: &str) -> bool {
    let Some(name) = name.strip_prefix("generation-") else {
        return false;
    };
    let Some((base, suffix)) = name.split_once(".duckdb") else {
        return false;
    };
    if !matches!(suffix, "" | ".wal" | ".wal.checkpoint" | ".wal.recovery") {
        return false;
    }
    let mut parts = base.split('-');
    let Some(identity) = parts.next() else {
        return false;
    };
    identity.len() == 32
        && identity
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        && parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts.next().is_none()
}

fn cleanup(root: &Path, keep: Option<&str>) -> Result<(), Error> {
    private_root(root)?;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::Configuration)?;
        if !owned_file(&name)
            || keep.is_some_and(|keep| {
                name == keep
                    || [".wal", ".wal.checkpoint", ".wal.recovery"]
                        .iter()
                        .any(|suffix| name == format!("{keep}{suffix}"))
            })
        {
            continue;
        }
        std::fs::remove_file(entry.path())?;
    }
    Ok(())
}
fn cleanup_spill(root: &Path) -> Result<(), Error> {
    let spill = root.join("spill");
    cleanup_spill_directory(&spill, &["mirror", "snapshot", operations::SPILL_DIRECTORY])?;
    for directory in ["mirror", "snapshot"] {
        cleanup_spill_directory(&spill.join(directory), &[])?;
    }
    Ok(())
}

pub(super) fn cleanup_spill_directory(
    directory: &Path,
    subdirectories: &[&str],
) -> Result<(), Error> {
    let entries = match std::fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() => std::fs::read_dir(directory)?,
        Ok(_) => return Err(Error::Configuration),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(Error::Configuration);
        };
        let number =
            |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
        let owned = name
            .strip_prefix("duckdb_temp_block-")
            .and_then(|name| name.strip_suffix(".block"))
            .is_some_and(number)
            || name
                .strip_prefix("duckdb_temp_storage_")
                .and_then(|name| name.strip_suffix(".tmp"))
                .and_then(|name| name.rsplit_once('-'))
                .is_some_and(|(kind, id)| {
                    !kind.is_empty()
                        && kind
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                        && number(id)
                });
        let kind = entry.file_type()?;
        if subdirectories.contains(&name) && kind.is_dir() {
            continue;
        }
        if !owned || !kind.is_file() {
            return Err(Error::Configuration);
        }
        std::fs::remove_file(entry.path())?;
    }
    Ok(())
}

fn open(root: &Path, state: &Delivery, bytes: u64) -> Result<numeric::Native, Error> {
    numeric::open(root, Some(&filename(state)), bytes)
}

struct WatchdogState {
    active: BTreeMap<u64, (Cancellation, Instant)>,
    generation: u64,
    stopped: bool,
}

pub(super) struct Watchdog {
    shared: Arc<(Mutex<WatchdogState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

pub(super) struct WatchdogGuard<'a> {
    watchdog: &'a Watchdog,
    generation: u64,
}

fn trigger_deadline(cancellation: &Cancellation) {
    let interrupt = {
        let mut state = cancellation
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.expired = true;
        state.interrupt.clone()
    };
    if let Some(interrupt) = interrupt {
        interrupt.interrupt();
    }
}

impl Watchdog {
    pub(super) fn start() -> Result<Arc<Self>, Error> {
        let shared = Arc::new((
            Mutex::new(WatchdogState {
                active: BTreeMap::new(),
                generation: 0,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let thread = thread::Builder::new()
            .name("ycoding-analytics-deadline".to_owned())
            .spawn(move || {
                let (lock, condvar) = &*worker_shared;
                let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
                loop {
                    if state.stopped {
                        break;
                    }
                    let Some((&generation, (cancellation, deadline))) = state
                        .active
                        .iter()
                        .min_by_key(|(_, (_, deadline))| deadline)
                    else {
                        state = condvar
                            .wait(state)
                            .unwrap_or_else(|error| error.into_inner());
                        continue;
                    };
                    let deadline = *deadline;
                    let now = Instant::now();
                    if now >= deadline {
                        let cancellation = cancellation.clone();
                        state.active.remove(&generation);
                        drop(state);
                        trigger_deadline(&cancellation);
                        state = lock.lock().unwrap_or_else(|error| error.into_inner());
                        continue;
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let (guard, _) = condvar
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(|error| error.into_inner());
                    state = guard;
                }
            })?;
        Ok(Arc::new(Self {
            shared,
            thread: Some(thread),
        }))
    }

    pub(super) fn arm(&self, cancellation: Cancellation, deadline: Instant) -> WatchdogGuard<'_> {
        let generation = self.arm_raw(cancellation, deadline);
        WatchdogGuard {
            watchdog: self,
            generation,
        }
    }

    fn arm_raw(&self, cancellation: Cancellation, deadline: Instant) -> u64 {
        let (lock, condvar) = &*self.shared;
        let generation = {
            let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            state.active.insert(generation, (cancellation, deadline));
            generation
        };
        condvar.notify_one();
        generation
    }

    fn disarm_raw(&self, generation: u64) {
        let (lock, condvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        if state.active.remove(&generation).is_some() {
            condvar.notify_one();
        }
    }
}

impl Drop for WatchdogGuard<'_> {
    fn drop(&mut self) {
        self.watchdog.disarm_raw(self.generation);
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.shared;
        {
            let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
            state.stopped = true;
            state.active.clear();
        }
        condvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
struct DeadlineGuard {
    watchdog: Arc<Watchdog>,
    generation: u64,
}
#[cfg(test)]
impl DeadlineGuard {
    fn start(cancellation: Cancellation, deadline: Instant) -> Result<Self, Error> {
        let watchdog = Watchdog::start()?;
        let generation = watchdog.arm_raw(cancellation, deadline);
        Ok(Self {
            watchdog,
            generation,
        })
    }
}
#[cfg(test)]
impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        self.watchdog.disarm_raw(self.generation);
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;

    #[test]
    fn single_persistent_watchdog_reuses_one_thread_and_fires_only_on_timeout() {
        let watchdog = Watchdog::start().unwrap();
        let thread_id = watchdog.thread.as_ref().unwrap().thread().id();

        for _ in 0..8 {
            let cancellation = Cancellation::default();
            let guard = watchdog.arm(
                cancellation.clone(),
                Instant::now() + Duration::from_secs(5),
            );
            drop(guard);
            assert!(!cancellation.0.state.lock().unwrap().expired);
            assert_eq!(watchdog.thread.as_ref().unwrap().thread().id(), thread_id);
        }

        let expiring = Cancellation::default();
        let independent = Cancellation::default();
        let _independent =
            watchdog.arm(independent.clone(), Instant::now() + Duration::from_secs(5));
        let _guard = watchdog.arm(expiring.clone(), Instant::now() + Duration::from_millis(20));
        let start = Instant::now();
        while !expiring.0.state.lock().unwrap().expired {
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!independent.0.state.lock().unwrap().expired);
        drop(_guard);
        drop(_independent);
        drop(watchdog);
    }

    #[test]
    fn operations_sidecar_survives_generation_cleanup_and_opens_independently() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("ycoding-sidecar-{}-{nanos}", std::process::id()));
        let lease = lock_root(&root).unwrap();
        assert!(matches!(lock_root(&root), Err(Error::Busy)));
        let bytes = crate::analytics::STORAGE_BYTES;
        let mirror_name = "generation-00000000000000000000000000000001-1-1.duckdb";
        let mirror = numeric::open(&root, Some(mirror_name), bytes).unwrap();
        mirror.execute_batch("CREATE TABLE private_source(value VARCHAR); INSERT INTO private_source VALUES ('private synthetic value');").unwrap();
        let operations = numeric::open_operations(&root, bytes).unwrap();
        operations
            .execute_batch(
                "CREATE TABLE public_shape(value UBIGINT); INSERT INTO public_shape VALUES (10);",
            )
            .unwrap();
        assert!(
            operations
                .prepare("SELECT value FROM private_source")
                .is_err()
        );
        drop(mirror);
        cleanup(&root, None).unwrap();
        cleanup_spill(&root).unwrap();
        assert!(!root.join(mirror_name).exists());
        assert_eq!(
            operations
                .query_row("SELECT value FROM public_shape", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            10
        );
        drop(operations);
        std::fs::write(root.join(operations::FILENAME), b"invalid DuckDB").unwrap();
        assert!(numeric::open_operations(&root, bytes).is_err());
        let rebuilt = numeric::open(&root, Some(mirror_name), bytes).unwrap();
        assert!(rebuilt.prepare("SELECT value FROM public_shape").is_err());
        drop(rebuilt);
        drop(lease);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deadline_during_rebuild_releases_progress_snapshot() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ycoding-worker-deadline-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::Store::disposable(
            crate::Options::core(),
            crate::native::catalog(crate::native::DatabaseKind::Core),
            crate::Metadata::new([91; 16], 1),
        )
        .unwrap();
        let derived = root.join("derived");
        let mut worker = Worker {
            schema: schema(crate::analytics::reports::SOURCES),
            store: store.client(),
            root: derived,
            sources: crate::analytics::reports::SOURCES,
            connection: None,
            generation: None,
            progress: None,
            exhausted: None,
            staged: None,
            copied: None,
            compacted: None,
            storage_bytes: crate::analytics::STORAGE_BYTES,
            before_release: None,
            lease: None,
        };
        let mut watchdog = Some(Watchdog::start().unwrap());
        let start_deadline = Instant::now() + crate::analytics::REPORT_DEADLINE;
        worker
            .start_rebuild(&Cancellation::default(), start_deadline)
            .unwrap();
        assert!(worker.progress.is_some());
        assert_eq!(store.client().active_snapshots(), 0);
        let copy_deadline = Instant::now() + crate::analytics::REPORT_DEADLINE;
        worker
            .copy_slice(&Cancellation::default(), copy_deadline, copy_deadline)
            .unwrap();
        assert_eq!(store.client().active_snapshots(), 0);

        let cancellation = Cancellation::default();
        let expired = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let result = serve(&mut worker, &mut watchdog, &cancellation, expired, |_| {
            Ok(())
        });
        assert!(matches!(result, Err(Error::Deadline)));
        assert!(worker.progress.is_none());
        assert_eq!(store.client().active_snapshots(), 0);

        drop(watchdog);
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn maintenance_yield_bounds_copy_slice_while_preserving_commit_headroom() {
        let now = Instant::now();
        assert_eq!(
            maintenance_yield_at(now, now + crate::analytics::MAINTENANCE_DEADLINE)
                .duration_since(now),
            MAINTENANCE_SLICE_BUDGET
        );
        assert_eq!(
            maintenance_yield_at(now, now + crate::analytics::REPORT_DEADLINE).duration_since(now),
            MAINTENANCE_SLICE_BUDGET
        );
        assert_eq!(
            maintenance_yield_at(now, now + Duration::from_millis(200)).duration_since(now),
            Duration::from_millis(100)
        );
        assert_eq!(
            maintenance_yield_at(now, now.checked_sub(Duration::from_secs(1)).unwrap_or(now)),
            now
        );
    }

    #[test]
    fn verify_root_cached_rejects_foreign_entries_and_restores_permissions() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("ycoding-root-cache-{}-{nanos}", std::process::id()));
        let cache = Mutex::new(None);
        verify_root_cached(&root, &cache).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::symlink_metadata(&root)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
            verify_root_cached(&root, &cache).unwrap();
            assert_eq!(
                std::fs::symlink_metadata(&root)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        std::fs::write(root.join("foreign-file"), b"unowned").unwrap();
        assert!(matches!(
            verify_root_cached(&root, &cache),
            Err(Error::Configuration)
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
