pub use super::super::process::Member as Process;
#[cfg(target_os = "macos")]
use super::super::process::macos;
use super::super::process::{self, GroupSystem, NativeGroupSystem, tree};
#[cfg(not(target_os = "macos"))]
use super::super::process::{Command, RunOptions};
#[cfg(not(target_os = "macos"))]
use std::io::Read;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Bound,
    sync::{Arc, OnceLock},
    time::Duration,
};
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, shell::Id};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Shell, ShellTable},
    session::{EventTable, SessionTable, Task, TaskTable},
    tuple_key,
};

pub const TERMINATE_GRACE: Duration = Duration::from_secs(3);
pub(crate) const OWNER_EXIT_WAIT: Duration = Duration::from_secs(60);
const OWNER_EXIT_POLL: Duration = Duration::from_millis(100);
const STARTED_TYPE: &str = "session.execution.started.1";
const PAGE_SIZE: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Owner {
    Absent,
    Live,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessSnapshot {
    processes: Vec<Process>,
    observed: Option<BTreeSet<u32>>,
}

impl ProcessSnapshot {
    pub fn new(processes: Vec<Process>) -> Self {
        Self {
            processes,
            ..Self::default()
        }
    }

    pub fn as_slice(&self) -> &[Process] {
        &self.processes
    }

    pub fn into_vec(self) -> Vec<Process> {
        self.processes
    }

    pub(crate) fn owner(&self, pid: Option<i64>, started: Option<&LosslessString>) -> Owner {
        let Some(pid) = pid.and_then(valid_pid) else {
            return Owner::Absent;
        };
        if self
            .observed
            .as_ref()
            .is_some_and(|scope| !scope.contains(&pid))
        {
            return Owner::Unknown;
        }
        let Some(process) = self.processes.iter().find(|process| process.pid == pid) else {
            return Owner::Absent;
        };
        match started.map(LosslessString::as_str) {
            Some(None | Some("")) => Owner::Unknown,
            Some(Some(start)) if process.matches_start(start) => Owner::Live,
            _ => Owner::Absent,
        }
    }

    pub(crate) fn task_owner(&self, row: &Task) -> Owner {
        self.owner(row.owner_pid, row.owner_started.as_ref())
    }
}

impl From<Vec<Process>> for ProcessSnapshot {
    fn from(processes: Vec<Process>) -> Self {
        Self::new(processes)
    }
}

impl AsRef<[Process]> for ProcessSnapshot {
    fn as_ref(&self) -> &[Process] {
        self.as_slice()
    }
}

pub(crate) type OwnerClaim = (i64, LosslessString);

fn claim_pids(owners: &[OwnerClaim]) -> BTreeSet<u32> {
    owners
        .iter()
        .filter_map(|(pid, _)| valid_pid(*pid))
        .collect()
}

fn running_elsewhere(snapshot: &ProcessSnapshot, (pid, started): &OwnerClaim) -> bool {
    valid_pid(*pid) != Some(std::process::id())
        && snapshot.owner(Some(*pid), Some(started)) == Owner::Live
}

pub(crate) async fn observe_after_exit<P, F>(
    owners: &[OwnerClaim],
    processes: P,
    wait: Duration,
) -> io::Result<ProcessSnapshot>
where
    P: Fn(BTreeSet<u32>) -> F,
    F: std::future::Future<Output = io::Result<ProcessSnapshot>>,
{
    let deadline = std::time::Instant::now() + wait;
    loop {
        let snapshot = processes(claim_pids(owners)).await?;
        let running = owners
            .iter()
            .filter(|owner| running_elsewhere(&snapshot, owner))
            .count();
        if running == 0 {
            return Ok(snapshot);
        }
        if std::time::Instant::now() >= deadline {
            tracing::warn!(
                count = running,
                "a previous owner is still running; its work was left untouched"
            );
            return Ok(snapshot);
        }
        crate::exec::sleep(OWNER_EXIT_POLL).await;
    }
}

pub(crate) fn owner_pids<'a>(rows: impl IntoIterator<Item = &'a Task>) -> BTreeSet<u32> {
    rows.into_iter()
        .filter_map(|row| valid_pid(row.owner_pid?))
        .collect()
}

fn valid_pid(pid: i64) -> Option<u32> {
    (1..=i64::from(i32::MAX))
        .contains(&pid)
        .then_some(pid as u32)
}

#[cfg(target_os = "macos")]
pub async fn processes(owners: BTreeSet<u32>) -> io::Result<Vec<Process>> {
    crate::exec::spawn_blocking(move || {
        owners
            .into_iter()
            .filter_map(|pid| macos::member(pid).transpose())
            .collect()
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(target_os = "macos")]
pub(crate) async fn observe(owners: BTreeSet<u32>) -> io::Result<ProcessSnapshot> {
    crate::exec::spawn_blocking(move || {
        let mut processes = Vec::new();
        let mut observed = BTreeSet::new();
        let requested = owners.len();
        for pid in owners {
            match macos::member(pid) {
                Ok(Some(process)) => processes.push(process),
                Ok(None) => (),
                Err(_) => continue,
            }
            observed.insert(pid);
        }
        if observed.len() < requested {
            tracing::warn!(
                count = requested - observed.len(),
                "process owner observation unavailable"
            );
        }
        ProcessSnapshot {
            processes,
            observed: Some(observed),
        }
    })
    .await
    .map_err(io::Error::other)
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn observe(_: BTreeSet<u32>) -> io::Result<ProcessSnapshot> {
    shell_processes().await.map(ProcessSnapshot::new)
}

#[cfg(not(target_os = "macos"))]
pub async fn processes(owners: BTreeSet<u32>) -> io::Result<Vec<Process>> {
    Ok(shell_processes()
        .await?
        .into_iter()
        .filter(|process| owners.contains(&process.pid))
        .collect())
}

#[cfg(not(target_os = "macos"))]
async fn shell_processes() -> io::Result<Vec<Process>> {
    let mut command = Command::new("ps", ["-axo", "pid=,pgid=,lstart="]);
    command.stdin = process::Input::Ignore;
    command.env.insert("LC_ALL".into(), "C".into());
    command.env.insert("TZ".into(), "UTC".into());
    let result = process::run(
        command,
        RunOptions {
            max_output_bytes: Some(4 * 1024 * 1024),
            max_error_bytes: Some(1024),
            ..Default::default()
        },
    )
    .await?;
    result.require_success()?;
    parse_processes(&result.stdout, result.stdout_truncated)
}

#[cfg(any(test, not(target_os = "macos")))]
fn parse_processes(stdout: &[u8], truncated: bool) -> io::Result<Vec<Process>> {
    if truncated {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Truncated ps inventory",
        ));
    }
    tree::ps_lines(stdout)?
        .map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [pid, pgid, start @ ..] = fields.as_slice() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            Process::from_ps(pid, pgid, start)
        })
        .collect()
}

pub fn alive(snapshot: &[Process], pid: Option<i64>, started: Option<&LosslessString>) -> bool {
    pid.zip(started.and_then(LosslessString::as_str))
        .is_some_and(|(pid, started)| {
            snapshot
                .iter()
                .any(|item| i64::from(item.pid) == pid && item.matches_start(started))
        })
}

pub(crate) fn locally_owned(task: &Task) -> bool {
    task.owner_pid.is_none_or(|pid| {
        current_owner().is_some_and(|owner| {
            i64::from(owner.pid) == pid
                && task.owner_started.as_ref().and_then(LosslessString::as_str)
                    == Some(owner.started.as_str())
        })
    })
}

pub(crate) fn current_owner() -> Option<&'static Process> {
    static OWNER: OnceLock<Process> = OnceLock::new();
    if let Some(owner) = OWNER.get() {
        return Some(owner);
    }
    let owner = {
        let pid = std::process::id();
        #[cfg(target_os = "macos")]
        {
            macos::member(pid).ok()?
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut child = std::process::Command::new("ps")
                .args(["-o", "pid=,pgid=,lstart=", "-p", &pid.to_string()])
                .env("LC_ALL", "C")
                .env("TZ", "UTC")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            let mut stdout = Vec::new();
            let read = child.stdout.take()?.take(4097).read_to_end(&mut stdout);
            let status = child.wait().ok()?;
            read.ok()?;
            if !status.success() || stdout.len() > 4096 {
                return None;
            }
            parse_processes(&stdout, false)
                .ok()?
                .into_iter()
                .find(|item| item.pid == pid)
        }
    }?;
    Some(OWNER.get_or_init(|| owner))
}

#[cfg(target_os = "macos")]
pub async fn identify(pid: u32) -> Option<Process> {
    macos::members(pid, false).await.ok()?.pop()
}

#[cfg(not(target_os = "macos"))]
pub async fn identify(pid: u32) -> Option<Process> {
    shell_processes()
        .await
        .ok()?
        .into_iter()
        .find(|item| item.pid == pid)
}

#[derive(Clone)]
pub struct Ledger(Client);

#[derive(Clone, Debug)]
struct Pending {
    row: Shell,
    start_seq: i64,
    #[cfg(unix)]
    witnesses: Option<tree::VerifiedMembers>,
}

struct RetryGroups {
    client: Client,
    versions: Option<ycoding_store::Versions>,
}

impl std::fmt::Debug for RetryGroups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RetryGroups")
    }
}

impl GroupSystem for RetryGroups {
    fn read(&self, pid: u32, grouped: bool) -> process::Members<'_> {
        NativeGroupSystem.read(pid, grouped)
    }

    fn signal(&self, target: i32, signal: process::KillSignal) -> io::Result<()> {
        if !self
            .versions
            .as_ref()
            .is_some_and(|versions| self.client.versions_current(versions))
        {
            return Err(io::Error::other(
                "shell claims changed during reconciliation",
            ));
        }
        NativeGroupSystem.signal(target, signal)
    }
}

#[derive(Default, Debug)]
pub struct Reconciliation {
    pub process_list_unavailable: bool,
    pub signal_failures: Vec<(LosslessString, String)>,
    retry: Vec<Pending>,
}

impl Reconciliation {
    pub fn needs_retry(&self) -> bool {
        !self.retry.is_empty()
    }
}

impl Ledger {
    pub fn new(store: Client) -> Self {
        Self(store)
    }

    pub async fn record(
        &self,
        id: &Id,
        pid: u32,
        started: Option<String>,
        owner: &Process,
    ) -> Result<(), Error> {
        let row = Shell {
            id: shell_id(id),
            session_id: None,
            pid: i64::from(pid),
            process_started: started.map(Into::into),
            owner_pid: i64::from(owner.pid),
            owner_started: owner.started.clone().into(),
            notice_pending: 0,
            time_created: super::super::now() as i64,
            time_lost: None,
            start_seq: -1,
        };
        self.0.submit(move |tx| ShellTable::insert(tx, &row))?.await
    }

    pub async fn release(&self, id: &Id) -> Result<(), Error> {
        let key = key(&shell_id(id));
        self.0
            .submit(move |tx| {
                if tx
                    .get::<ShellTable>(&key)?
                    .is_some_and(|row| row.notice_pending == 0)
                {
                    tx.delete::<ShellTable>(&key)?;
                }
                Ok(())
            })?
            .await
    }

    pub async fn notice_owed(
        &self,
        id: &Id,
        session_id: ycoding_schema::session_id::SessionId,
    ) -> Result<(), Error> {
        let key = key(&shell_id(id));
        self.0
            .submit(move |tx| {
                if let Some(mut row) = tx.get::<ShellTable>(&key)? {
                    row.session_id = Some(session_id.into_lossless());
                    row.notice_pending = 1;
                    ShellTable::put(tx, &row)?;
                }
                Ok(())
            })?
            .await
    }

    pub async fn notice_admitted(&self, id: &Id) -> Result<(), Error> {
        let key = key(&shell_id(id));
        self.0
            .submit(move |tx| {
                tx.delete::<ShellTable>(&key)?;
                Ok(())
            })?
            .await
    }

    pub async fn notice_cleared(&self, id: &Id) -> Result<(), Error> {
        let key = key(&shell_id(id));
        self.0
            .submit(move |tx| {
                if let Some(mut row) = tx.get::<ShellTable>(&key)? {
                    row.notice_pending = 0;
                    ShellTable::put(tx, &row)?;
                }
                Ok(())
            })?
            .await
    }

    pub fn lost_sessions(&self) -> Result<Vec<LosslessString>, Error> {
        let snapshot = self.0.snapshot()?;
        let mut sessions = BTreeSet::new();
        for row in rows::<ShellTable>(&snapshot)? {
            if row.time_lost.is_none() {
                continue;
            }
            if let Some(id) = row.session_id
                && snapshot.get::<SessionTable>(&key(&id))?.is_some()
                && !terminal(snapshot.get::<TaskTable>(&key(&id))?)
                && latest_start_in_snapshot(&snapshot, &id)? <= row.start_seq
            {
                sessions.insert(id);
            }
        }
        Ok(sessions.into_iter().collect())
    }

    pub(crate) async fn claim_owners(&self) -> Result<Vec<OwnerClaim>, Error> {
        let client = self.0.clone();
        crate::exec::spawn_blocking(move || -> Result<Vec<OwnerClaim>, Error> {
            Ok(client
                .snapshot()?
                .scan::<ShellTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?
                .into_iter()
                .filter(|row| row.time_lost.is_none())
                .map(|row| (row.owner_pid, row.owner_started))
                .collect())
        })
        .await
        .map_err(|_| Error::Rejected("shell owner scan failed"))?
    }

    pub async fn reconcile(&self, grace: Duration) -> io::Result<Reconciliation> {
        self.reconcile_and_snapshot(grace)
            .await
            .map(|(report, _)| report)
    }

    pub async fn reconcile_and_snapshot(
        &self,
        grace: Duration,
    ) -> io::Result<(Reconciliation, Option<ProcessSnapshot>)> {
        self.reconcile_with_system(grace, Arc::new(NativeGroupSystem))
            .await
    }

    async fn reconcile_with_system(
        &self,
        grace: Duration,
        system: Arc<dyn GroupSystem>,
    ) -> io::Result<(Reconciliation, Option<ProcessSnapshot>)> {
        let client = self.0.clone();
        let (pending, stale_keys) = crate::exec::spawn_blocking(move || -> Result<_, Error> {
            let snapshot = client.snapshot()?;
            let mut cursor: Option<Vec<u8>> = None;
            let mut pending = Vec::new();
            let mut stale_keys = Vec::new();
            loop {
                let page = snapshot.scan::<ShellTable>(
                    cursor.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    PAGE_SIZE,
                )?;
                let next = (page.len() == PAGE_SIZE)
                    .then(|| ShellTable::primary_key(page.last().unwrap()));
                for row in page {
                    if row.time_lost.is_none() {
                        let start_seq = match &row.session_id {
                            Some(id) if row.notice_pending != 0 => {
                                latest_start_in_snapshot(&snapshot, id)?
                            }
                            _ => -1,
                        };
                        pending.push(Pending {
                            row,
                            start_seq,
                            #[cfg(unix)]
                            witnesses: None,
                        });
                        continue;
                    }
                    let unacknowledged = match &row.session_id {
                        Some(id) => {
                            snapshot.get::<SessionTable>(&key(id))?.is_some()
                                && !terminal(snapshot.get::<TaskTable>(&key(id))?)
                                && latest_start_in_snapshot(&snapshot, id)? <= row.start_seq
                        }
                        None => false,
                    };
                    if !unacknowledged {
                        stale_keys.push(ShellTable::primary_key(&row));
                    }
                }
                if next.is_none() {
                    return Ok((pending, stale_keys));
                }
                cursor = next;
            }
        })
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
        if !stale_keys.is_empty() {
            let mut stale = stale_keys.into_iter();
            loop {
                let batch: Vec<_> = stale.by_ref().take(PAGE_SIZE).collect();
                if batch.is_empty() {
                    break;
                }
                self.0
                    .submit(move |tx| {
                        for primary_key in batch {
                            let Some(row) = tx.get::<ShellTable>(&primary_key)? else {
                                continue;
                            };
                            if row.time_lost.is_none() {
                                continue;
                            }
                            let unacknowledged = match &row.session_id {
                                Some(id) => {
                                    tx.get::<SessionTable>(&key(id))?.is_some()
                                        && !terminal(tx.get::<TaskTable>(&key(id))?)
                                        && latest_start(tx, id)? <= row.start_seq
                                }
                                None => false,
                            };
                            if !unacknowledged {
                                tx.delete::<ShellTable>(&primary_key)?;
                            }
                        }
                        Ok(())
                    })
                    .map_err(io::Error::other)?
                    .await
                    .map_err(io::Error::other)?;
            }
        }
        self.settle_pending(pending, BTreeSet::new(), grace, system)
            .await
            .map_err(io::Error::other)
    }

    pub async fn retry(
        &self,
        previous: &Reconciliation,
        grace: Duration,
    ) -> Result<Reconciliation, Error> {
        let client = self.0.clone();
        let candidates = previous.retry.clone();
        let (pending, protected, system) =
            crate::exec::spawn_blocking(move || -> Result<_, Error> {
                let snapshot = client.snapshot()?;
                let mut candidates = candidates
                    .into_iter()
                    .map(|claim| (claim.row.id.clone(), claim))
                    .collect::<BTreeMap<_, _>>();
                let mut pending = Vec::new();
                let mut protected = BTreeSet::new();
                let mut after = None;
                loop {
                    let page = snapshot.scan::<ShellTable>(
                        after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                        Bound::Unbounded,
                        PAGE_SIZE,
                    )?;
                    let done = page.len() < PAGE_SIZE;
                    after = page.last().map(ShellTable::primary_key);
                    for row in page {
                        if row.time_lost.is_some() {
                            continue;
                        }
                        if let Some(claim) = candidates.remove(&row.id)
                            && claim.row == row
                        {
                            #[cfg(unix)]
                            let claim = Pending {
                                witnesses: Some(claim.witnesses.unwrap_or_default()),
                                ..claim
                            };
                            pending.push(claim);
                        } else if let Some(pid) = valid_pid(row.pid) {
                            protected.insert(pid);
                        }
                    }
                    if done {
                        break;
                    }
                }
                let versions = snapshot.versions(&[ShellTable::NAME]);
                Ok((pending, protected, RetryGroups { client, versions }))
            })
            .await
            .map_err(|error| {
                if error.is_overloaded() {
                    Error::QueueFull
                } else {
                    Error::Rejected("shell retry scan failed")
                }
            })??;
        self.settle_pending(pending, protected, grace, Arc::new(system))
            .await
            .map(|(report, _)| report)
    }

    async fn settle_pending(
        &self,
        pending: Vec<Pending>,
        mut protected: BTreeSet<u32>,
        grace: Duration,
        system: Arc<dyn GroupSystem>,
    ) -> Result<(Reconciliation, Option<ProcessSnapshot>), Error> {
        let mut report = Reconciliation::default();
        if pending.is_empty() {
            return Ok((report, None));
        }
        let owners = pending
            .iter()
            .filter_map(|claim| valid_pid(claim.row.owner_pid))
            .collect();
        let snapshot = match observe(owners).await {
            Ok(snapshot) => snapshot,
            Err(_) => {
                report.process_list_unavailable = true;
                report.retry = pending;
                return Ok((report, None));
            }
        };
        let mut groups = BTreeMap::<u32, Vec<Pending>>::new();
        let mut unknown = BTreeSet::new();
        let mut orphaned = Vec::new();
        for claim in pending {
            let row = &claim.row;
            let pid = valid_pid(row.pid).filter(|pid| *pid > 1);
            let owner = snapshot.owner(Some(row.owner_pid), Some(&row.owner_started));
            match owner {
                Owner::Live => {
                    protected.extend(pid);
                    continue;
                }
                Owner::Unknown => {
                    unknown.extend(pid);
                    report.process_list_unavailable = true;
                    report.retry.push(claim);
                    continue;
                }
                Owner::Absent => (),
            }
            let Some(pid) = pid else {
                orphaned.push(claim);
                continue;
            };
            if !cfg!(target_os = "macos")
                && !snapshot.as_slice().iter().any(|item| item.pgid == pid)
            {
                orphaned.push(claim);
                continue;
            }
            groups.entry(pid).or_default().push(claim);
        }
        for pid in unknown {
            if let Some(claims) = groups.remove(&pid) {
                report.retry.extend(claims);
            }
        }
        #[cfg(windows)]
        {
            let _ = (grace, system);
            for claim in groups.into_values().flatten() {
                report.signal_failures.push((
                    claim.row.id,
                    "POSIX shell reconciliation is unavailable on Windows".into(),
                ));
            }
        }
        #[cfg(unix)]
        {
            use futures_util::{StreamExt, stream};
            let mut cleanup = stream::iter(groups)
                .map(|(pid, mut claims)| {
                    let system = system.clone();
                    let protected = protected.contains(&pid);
                    async move {
                        let birth = &claims[0].row.process_started;
                        let matching = claims
                            .iter()
                            .all(|claim| claim.row.process_started == *birth);
                        let conflict = protected || !matching;
                        let started = birth
                            .as_ref()
                            .filter(|_| matching)
                            .and_then(LosslessString::as_str)
                            .map(str::to_owned);
                        let mut group = tree::Group::recorded(system, pid, started);
                        group.witnesses = claims[0].witnesses.clone();
                        let result = if conflict {
                            match group.populated().await {
                                Ok(false) => Ok(()),
                                _ => Err(tree::CleanupError::Observation(io::Error::other(
                                    "Conflicting process ownership",
                                ))),
                            }
                        } else {
                            group
                                .escalate(process::KillOptions {
                                    signal: process::KillSignal::Term,
                                    force_kill_after: Some(grace),
                                })
                                .await
                        };
                        if !conflict && result.is_err() {
                            for claim in &mut claims {
                                claim.witnesses.clone_from(&group.witnesses);
                            }
                        }
                        (claims, result)
                    }
                })
                .buffer_unordered(PAGE_SIZE);
            while let Some((claims, result)) = cleanup.next().await {
                match result {
                    Ok(()) => orphaned.extend(claims),
                    Err(error) => {
                        match error {
                            tree::CleanupError::Observation(_) => {
                                report.process_list_unavailable = true
                            }
                            tree::CleanupError::Signal(error) => report
                                .signal_failures
                                .push((claims[0].row.id.clone(), error.to_string())),
                        }
                        report.retry.extend(claims);
                    }
                }
            }
        }
        let mut orphaned = orphaned.into_iter();
        loop {
            let batch: Vec<_> = orphaned.by_ref().take(PAGE_SIZE).collect();
            if batch.is_empty() {
                break;
            }
            self.0
                .submit(move |tx| {
                    for Pending {
                        mut row, start_seq, ..
                    } in batch
                    {
                        let primary = ShellTable::primary_key(&row);
                        if tx.get::<ShellTable>(&primary)?.as_ref() != Some(&row) {
                            continue;
                        }
                        if let Some(owner) = &row.session_id
                            && row.notice_pending != 0
                            && !terminal(tx.get::<TaskTable>(&key(owner))?)
                        {
                            row.time_lost = Some(super::super::now() as i64);
                            row.start_seq = start_seq;
                            ShellTable::put(tx, &row)?;
                        } else {
                            tx.delete::<ShellTable>(&primary)?;
                        }
                    }
                    Ok(())
                })?
                .await?;
            if !orphaned.as_slice().is_empty() {
                crate::exec::yield_now().await;
            }
        }
        let complete =
            (!cfg!(target_os = "macos") && !report.process_list_unavailable).then_some(snapshot);
        Ok((report, complete))
    }
}

fn terminal(task: Option<Task>) -> bool {
    task.is_some_and(|task| {
        matches!(
            task.state.as_str(),
            Some("completed" | "failed" | "cancelled" | "lost")
        )
    })
}
fn latest_start(tx: &mut Write<'_>, session: &LosslessString) -> Result<i64, Error> {
    let prefix = started_prefix(session);
    Ok(tx
        .index_range::<EventTable>("event_aggregate_type_seq_idx", started_query(&prefix))?
        .first()
        .map_or(-1, |event| event.record.seq))
}
fn latest_start_in_snapshot(snapshot: &Snapshot, session: &LosslessString) -> Result<i64, Error> {
    let prefix = started_prefix(session);
    Ok(snapshot
        .index_range::<EventTable>("event_aggregate_type_seq_idx", started_query(&prefix))?
        .first()
        .map_or(-1, |event| event.record.seq))
}
fn started_prefix(session: &LosslessString) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(session),
        KeyPart::String(&STARTED_TYPE.into()),
    ])
}
fn started_query(prefix: &[u8]) -> IndexQuery<'_> {
    IndexQuery {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
        prefix: Some(prefix),
        order: IndexOrder::Descending,
        after: None,
        limit: 1,
    }
}

pub fn survivors(row: &Shell, snapshot: &[Process]) -> bool {
    valid_pid(row.pid)
        .filter(|pid| *pid > 1)
        .is_some_and(|pid| {
            tree::owns_group(
                snapshot,
                pid,
                row.process_started
                    .as_ref()
                    .and_then(LosslessString::as_str),
            )
        })
}

fn rows<T: TableSpec>(snapshot: &Snapshot) -> Result<Vec<T::Record>, Error> {
    let mut rows = Vec::new();
    let mut cursor = None;
    loop {
        let page = snapshot.scan::<T>(
            cursor.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE_SIZE,
        )?;
        cursor = page.last().map(T::primary_key);
        rows.extend(page);
        if cursor.is_none() {
            return Ok(rows);
        }
    }
}

fn shell_id(id: &Id) -> LosslessString {
    let JsonValue::String(id) = id.encode() else {
        unreachable!("shell ID encodes as string")
    };
    id
}
fn key(id: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(id)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn ownership_repair_rejects_incomplete_ps_inventory() {
        let valid = " 42 42 Thu Jan  1 00:00:00 1970\n";
        assert_eq!(
            parse_processes(valid.as_bytes(), false).unwrap()[0].started,
            "Thu Jan 1 00:00:00 1970"
        );
        assert!(parse_processes(valid.as_bytes(), true).is_err());
        assert!(parse_processes(b"", false).is_err());
        for tail in [
            "43 43 Thu Jan",
            "bad 44 Thu Jan  1 00:00:00 1970\n",
            "45 45 invalid\n",
        ] {
            let parsed = parse_processes(format!("{valid}{tail}").as_bytes(), false);
            assert_eq!(parsed.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    fn orphan() -> Shell {
        Shell {
            id: "shl_owned".into(),
            session_id: None,
            pid: 42,
            process_started: Some("started".into()),
            owner_pid: 43,
            owner_started: "owner".into(),
            notice_pending: 0,
            time_created: 1,
            time_lost: None,
            start_seq: -1,
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn ownership_native_start_distinguishes_same_second_reuse_and_reads_old_rows() {
        let mut row = orphan();
        let processes = [Process {
            pid: 42,
            pgid: 42,
            started: "Thu Jan 1 00:00:00.123456 1970".into(),
        }];
        for (start, owned) in [
            ("Thu Jan 1 00:00:00.123456 1970", true),
            ("Thu Jan 1 00:00:00.987654 1970", false),
            ("Thu Jan 1 00:00:00 1970", true),
            ("Thu Jan 1 00:00:01 1970", false),
        ] {
            row.process_started = Some(start.into());
            assert_eq!(
                alive(&processes, Some(row.pid), row.process_started.as_ref()),
                owned,
                "{start}"
            );
            assert_eq!(survivors(&row, &processes), owned, "{start}");
        }
    }

    #[test]
    fn ownership_ledger_requires_matching_group_and_rejects_reused_leader() {
        let row = orphan();
        let mut leader = Process {
            pid: 42,
            pgid: 42,
            started: "started".into(),
        };
        let child = Process {
            pid: 44,
            pgid: 42,
            started: "later".into(),
        };
        assert!(survivors(&row, std::slice::from_ref(&leader)));
        assert!(survivors(&row, std::slice::from_ref(&child)));
        leader.pgid = 88;
        assert!(!survivors(&row, std::slice::from_ref(&leader)));
        leader.pgid = 42;
        leader.started = "replacement".into();
        assert!(!survivors(&row, &[child, leader]));
    }

    #[cfg(unix)]
    #[compio::test]
    async fn unavailable_group_observation_does_not_confirm_orphan_exit() {
        #[derive(Debug)]
        struct Denied;
        impl GroupSystem for Denied {
            fn read(&self, _: u32, _: bool) -> process::Members<'_> {
                Box::pin(async { Err(io::Error::from(io::ErrorKind::PermissionDenied)) })
            }
            fn signal(&self, _: i32, _: process::KillSignal) -> io::Result<()> {
                panic!("an unobserved group must not be signalled")
            }
        }
        let exited = tree::Group::recorded(Arc::new(Denied), 42, Some("started".into()))
            .sweep(Duration::from_millis(10))
            .await;
        assert_eq!(exited.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[compio::test]
    #[cfg(target_os = "macos")]
    async fn review_recovery_only_settles_conflicting_births_when_the_group_is_empty() {
        #[derive(Debug)]
        struct System(bool);
        impl GroupSystem for System {
            fn read(&self, pid: u32, grouped: bool) -> process::Members<'_> {
                assert_eq!((pid, grouped), (42, true));
                Box::pin(async move {
                    Ok(if self.0 {
                        vec![Process {
                            pid,
                            pgid: pid,
                            started: "started".into(),
                        }]
                    } else {
                        Vec::new()
                    })
                })
            }
            fn signal(&self, _: i32, _: process::KillSignal) -> io::Result<()> {
                panic!("a conflicting group must never be signalled")
            }
        }
        let store = crate::test_support::store();
        let ledger = Ledger::new(store.client());
        let row = Shell {
            owner_pid: i64::from(macos::tests::GONE),
            ..orphan()
        };
        let alias = Shell {
            id: "shl_alias".into(),
            process_started: Some("different".into()),
            ..row.clone()
        };
        store
            .submit(move |tx| {
                ShellTable::insert(tx, &row)?;
                ShellTable::insert(tx, &alias)
            })
            .unwrap()
            .await
            .unwrap();
        let (held, _) = ledger
            .reconcile_with_system(Duration::ZERO, Arc::new(System(true)))
            .await
            .unwrap();
        assert_eq!(
            rows::<ShellTable>(&store.snapshot().unwrap())
                .unwrap()
                .len(),
            2
        );
        let (empty, _) = ledger
            .reconcile_with_system(Duration::ZERO, Arc::new(System(false)))
            .await
            .unwrap();
        assert!(
            rows::<ShellTable>(&store.snapshot().unwrap())
                .unwrap()
                .is_empty(),
            "empty group left conflicting claims stranded"
        );
        assert!(held.needs_retry());
        assert!(!empty.needs_retry());
        assert!(!empty.process_list_unavailable);
    }

    #[compio::test]
    #[cfg(target_os = "macos")]
    async fn startup_recovery_deduplicates_failed_cleanup_and_rechecks_pid_reuse() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Debug, Default)]
        struct System {
            signals: AtomicUsize,
            reused: bool,
        }
        impl GroupSystem for System {
            fn read(&self, pid: u32, grouped: bool) -> process::Members<'_> {
                assert_eq!((pid, grouped), (42, true));
                Box::pin(async move {
                    Ok(vec![Process {
                        pid,
                        pgid: pid,
                        started: if self.reused {
                            "replacement"
                        } else {
                            "started"
                        }
                        .into(),
                    }])
                })
            }
            fn signal(&self, target: i32, signal: process::KillSignal) -> io::Result<()> {
                assert!(!self.reused);
                assert_eq!((target, signal), (-42, process::KillSignal::Term));
                self.signals.fetch_add(1, Ordering::Relaxed);
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
        }
        let store = crate::test_support::store();
        let ledger = Ledger::new(store.client());
        let row = Shell {
            owner_pid: 2_000_000_000,
            ..orphan()
        };
        let alias = Shell {
            id: "shl_alias".into(),
            ..row.clone()
        };
        let pending = [row, alias];
        let insert = pending.clone();
        store
            .client()
            .submit(move |tx| {
                for row in insert {
                    ShellTable::insert(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        for reused in [false, true] {
            let system = Arc::new(System {
                reused,
                ..System::default()
            });
            let (report, _) = ledger
                .reconcile_with_system(Duration::ZERO, system.clone())
                .await
                .unwrap();
            assert_eq!(system.signals.load(Ordering::Relaxed), usize::from(!reused));
            assert_eq!(report.signal_failures.is_empty(), reused);
            assert_eq!(report.needs_retry(), !reused);
            assert!(!report.process_list_unavailable);
            let snapshot = store.client().snapshot().unwrap();
            for row in &pending {
                assert_eq!(
                    snapshot
                        .get::<ShellTable>(&ShellTable::primary_key(row))
                        .unwrap()
                        .as_ref(),
                    (!reused).then_some(row)
                );
            }
        }
    }

    #[compio::test]
    #[cfg(target_os = "macos")]
    async fn ownership_orphan_cleanup_requires_confirmation_and_preserves_retryable_rows() {
        use process::KillSignal;
        use std::sync::Mutex;

        #[derive(Debug)]
        struct System {
            fail: Option<KillSignal>,
            signals: Mutex<Vec<KillSignal>>,
        }

        impl GroupSystem for System {
            fn read(&self, pid: u32, grouped: bool) -> process::Members<'_> {
                assert!(grouped);
                assert_eq!(pid, 42);
                Box::pin(async move {
                    if self.signals.lock().unwrap().contains(&KillSignal::Kill) {
                        return Err(io::Error::from_raw_os_error(libc::EACCES));
                    }
                    Ok(vec![Process {
                        pid,
                        pgid: pid,
                        started: "started".into(),
                    }])
                })
            }

            fn signal(&self, target: i32, signal: KillSignal) -> io::Result<()> {
                assert_eq!(target, -42);
                self.signals.lock().unwrap().push(signal);
                if self.fail == Some(signal) {
                    return Err(io::Error::from_raw_os_error(libc::EPERM));
                }
                Ok(())
            }
        }

        let store = crate::test_support::store();
        let ledger = Ledger::new(store.client());
        let mut row = orphan();
        row.owner_pid = 2_000_000_000;
        let primary = ShellTable::primary_key(&row);
        let pending = row.clone();
        store
            .client()
            .submit(move |tx| ShellTable::insert(tx, &pending))
            .unwrap()
            .await
            .unwrap();
        for fail in [Some(KillSignal::Term), Some(KillSignal::Kill), None] {
            let system = Arc::new(System {
                fail,
                signals: Mutex::default(),
            });
            let (report, _) = ledger
                .reconcile_with_system(Duration::ZERO, system.clone())
                .await
                .unwrap();
            assert_eq!(report.process_list_unavailable, fail.is_none());
            assert_eq!(report.signal_failures.len(), usize::from(fail.is_some()));
            let signals = system.signals.lock().unwrap();
            let expected = [KillSignal::Term, KillSignal::Kill];
            let count = if fail == Some(KillSignal::Term) { 1 } else { 2 };
            assert_eq!(*signals, &expected[..count]);
            assert_eq!(
                store
                    .client()
                    .snapshot()
                    .unwrap()
                    .get::<ShellTable>(&primary)
                    .unwrap()
                    .as_ref(),
                Some(&row)
            );
        }
    }

    #[compio::test]
    async fn clean_ledger_reconcile_submits_zero_writes_and_returns_no_snapshot() {
        let store = crate::test_support::store();
        let ledger = Ledger::new(store.client());

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let hold = store
            .client()
            .submit(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let (report, snapshot) = crate::exec::timeout(
            Duration::from_secs(2),
            ledger.reconcile_and_snapshot(Duration::from_millis(10)),
        )
        .await
        .expect("empty ledger reconcile must not submit write transactions")
        .unwrap();
        assert!(!report.process_list_unavailable);
        assert!(report.signal_failures.is_empty());
        assert!(snapshot.is_none());

        release_tx.send(()).unwrap();
        hold.await.unwrap();
    }

    #[compio::test]
    async fn stale_lost_rows_are_pruned_without_spawning_ps() {
        let store = crate::test_support::store();
        let ledger = Ledger::new(store.client());
        let stale = Shell {
            id: "shl_stale".into(),
            session_id: None,
            pid: 99_999,
            process_started: None,
            owner_pid: 2_000_000_000,
            owner_started: "Thu Jan 1 00:00:00 1970".into(),
            notice_pending: 0,
            time_created: 1,
            time_lost: Some(2),
            start_seq: -1,
        };
        store
            .client()
            .submit(move |tx| ShellTable::insert(tx, &stale))
            .unwrap()
            .await
            .unwrap();

        let (report, snapshot) = ledger
            .reconcile_and_snapshot(Duration::from_millis(10))
            .await
            .unwrap();
        assert!(!report.process_list_unavailable);
        assert!(report.signal_failures.is_empty());
        assert!(snapshot.is_none());
        assert!(
            store
                .client()
                .snapshot()
                .unwrap()
                .get::<ShellTable>(&key(&"shl_stale".into()))
                .unwrap()
                .is_none()
        );
    }
}
