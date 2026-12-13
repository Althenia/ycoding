#[cfg(not(target_os = "macos"))]
use super::super::process::{self, Command, RunOptions};
#[cfg(target_os = "macos")]
use super::super::process::{Member, macos};
#[cfg(not(target_os = "macos"))]
use std::io::Read;
use std::{
    collections::BTreeSet,
    io,
    ops::Bound,
    sync::OnceLock,
    time::{Duration, Instant},
};
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, shell::Id};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Shell, ShellTable},
    session::{EventTable, SessionTable, Task, TaskTable},
    tuple_key,
};

pub const TERMINATE_GRACE: Duration = Duration::from_secs(3);
const STARTED_TYPE: &str = "session.execution.started.1";
const PAGE_SIZE: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub pgid: u32,
    pub started: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessSnapshot(Vec<Process>);

impl ProcessSnapshot {
    pub fn new(processes: Vec<Process>) -> Self {
        Self(processes)
    }

    pub fn as_slice(&self) -> &[Process] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<Process> {
        self.0
    }
}

impl From<Vec<Process>> for ProcessSnapshot {
    fn from(processes: Vec<Process>) -> Self {
        Self(processes)
    }
}

impl AsRef<[Process]> for ProcessSnapshot {
    fn as_ref(&self) -> &[Process] {
        &self.0
    }
}

#[cfg(target_os = "macos")]
impl From<Member> for Process {
    fn from(member: Member) -> Self {
        Self {
            pid: member.pid,
            pgid: member.pgid,
            started: member.started,
        }
    }
}

pub(crate) fn owner_pids(rows: &[Task]) -> BTreeSet<u32> {
    rows.iter()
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
    observe(owners, BTreeSet::new()).await
}

#[cfg(target_os = "macos")]
async fn observe(owners: BTreeSet<u32>, groups: BTreeSet<u32>) -> io::Result<Vec<Process>> {
    crate::exec::spawn_blocking(move || {
        let mut processes = Vec::new();
        for pid in owners {
            if let Some(member) = macos::member(pid)? {
                processes.push(Process::from(member));
            }
        }
        for group in groups {
            processes.extend(macos::group(group)?.into_iter().map(Process::from));
        }
        Ok(processes)
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(target_os = "macos")]
async fn shell_processes(rows: &[Shell]) -> io::Result<Vec<Process>> {
    let owners = rows
        .iter()
        .filter_map(|row| valid_pid(row.owner_pid))
        .collect();
    let groups = rows.iter().filter_map(|row| valid_pid(row.pid)).collect();
    observe(owners, groups).await
}

#[cfg(not(target_os = "macos"))]
pub async fn processes(owners: BTreeSet<u32>) -> io::Result<Vec<Process>> {
    Ok(shell_processes(&[])
        .await?
        .into_iter()
        .filter(|process| owners.contains(&process.pid))
        .collect())
}

#[cfg(not(target_os = "macos"))]
async fn shell_processes(_: &[Shell]) -> io::Result<Vec<Process>> {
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
    Ok(parse_processes(&result.stdout))
}

#[cfg(not(target_os = "macos"))]
fn parse_processes(stdout: &[u8]) -> Vec<Process> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            (fields.len() >= 3).then_some(())?;
            Some(Process {
                pid: fields[0].parse().ok()?,
                pgid: fields[1].parse().ok()?,
                started: fields[2..].join(" "),
            })
        })
        .collect()
}

pub fn alive(snapshot: &[Process], pid: Option<i64>, started: Option<&LosslessString>) -> bool {
    pid.zip(started.and_then(LosslessString::as_str))
        .is_some_and(|(pid, started)| {
            snapshot
                .iter()
                .any(|item| i64::from(item.pid) == pid && item.started == started)
        })
}

pub(crate) fn current_owner() -> Option<&'static Process> {
    static OWNER: OnceLock<Option<Process>> = OnceLock::new();
    OWNER
        .get_or_init(|| {
            let pid = std::process::id();
            #[cfg(target_os = "macos")]
            {
                macos::member(pid).ok()?.map(Process::from)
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
                parse_processes(&stdout)
                    .into_iter()
                    .find(|item| item.pid == pid)
            }
        })
        .as_ref()
}

#[cfg(target_os = "macos")]
pub async fn identify(pid: u32) -> Option<Process> {
    macos::member(pid).ok()?.map(Process::from)
}

#[cfg(not(target_os = "macos"))]
pub async fn identify(pid: u32) -> Option<Process> {
    shell_processes(&[])
        .await
        .ok()?
        .into_iter()
        .find(|item| item.pid == pid)
}

#[derive(Clone)]
pub struct Ledger(Client);

#[derive(Default, Debug)]
pub struct Reconciliation {
    pub process_list_unavailable: bool,
    pub signal_failures: Vec<(LosslessString, String)>,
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

    pub async fn reconcile(&self, grace: Duration) -> io::Result<Reconciliation> {
        self.reconcile_and_snapshot(grace)
            .await
            .map(|(report, _)| report)
    }

    pub async fn reconcile_and_snapshot(
        &self,
        grace: Duration,
    ) -> io::Result<(Reconciliation, Option<ProcessSnapshot>)> {
        let client = self.0.clone();
        let (pending, stale_keys) =
            crate::exec::spawn_blocking(move || -> Result<(Vec<Shell>, Vec<Vec<u8>>), Error> {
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
                            pending.push(row);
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
        let mut report = Reconciliation::default();
        if pending.is_empty() {
            return Ok((report, None));
        }
        let snapshot = match shell_processes(&pending).await {
            Ok(snapshot) => snapshot,
            Err(_) => {
                report.process_list_unavailable = true;
                return Ok((report, None));
            }
        };
        let mut work = crate::exec::JoinSet::new();
        let mut orphaned = Vec::new();
        for row in pending {
            if alive(&snapshot, Some(row.owner_pid), Some(&row.owner_started)) {
                continue;
            }
            if !survivors(&row, &snapshot) {
                orphaned.push(row);
                continue;
            }
            work.spawn(async move {
                let mut failures = Vec::new();
                if let Err(error) = signal(&row, false) {
                    failures.push((row.id.clone(), error.to_string()));
                }
                let exited =
                    group_exited(&row, grace, || shell_processes(std::slice::from_ref(&row))).await;
                if matches!(exited, Ok(false))
                    && let Err(error) = signal(&row, true)
                {
                    failures.push((row.id.clone(), error.to_string()));
                }
                (exited.ok().map(|_| row), failures)
            });
        }
        while let Some(result) = work.join_next().await {
            let (row, failures) = result.map_err(io::Error::other)?;
            if let Some(row) = row {
                orphaned.push(row);
            } else {
                report.process_list_unavailable = true;
            }
            report.signal_failures.extend(failures);
        }
        let mut orphaned = orphaned.into_iter();
        loop {
            let batch: Vec<_> = orphaned.by_ref().take(PAGE_SIZE).collect();
            if batch.is_empty() {
                break;
            }
            self.0
                .submit(move |tx| {
                    for mut row in batch {
                        if let Some(owner) = &row.session_id
                            && row.notice_pending != 0
                            && !terminal(tx.get::<TaskTable>(&key(owner))?)
                        {
                            row.time_lost = Some(super::super::now() as i64);
                            row.start_seq = latest_start(tx, owner)?;
                            ShellTable::put(tx, &row)?;
                        } else {
                            tx.delete::<ShellTable>(&ShellTable::primary_key(&row))?;
                        }
                    }
                    Ok(())
                })
                .map_err(io::Error::other)?
                .await
                .map_err(io::Error::other)?;
        }
        let complete = (!cfg!(target_os = "macos") && !report.process_list_unavailable)
            .then(|| ProcessSnapshot::new(snapshot));
        Ok((report, complete))
    }
}

async fn group_exited<F>(row: &Shell, grace: Duration, observe: impl Fn() -> F) -> io::Result<bool>
where
    F: Future<Output = io::Result<Vec<Process>>>,
{
    let deadline = Instant::now() + grace;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            crate::exec::sleep(Duration::from_millis(100).min(remaining)).await;
        }
        if !survivors(row, &observe().await?) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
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
    // PID zero addresses the caller's process group and is never a shell owner.
    if row.pid <= 0 {
        return false;
    }
    if let Some(leader) = snapshot.iter().find(|item| i64::from(item.pid) == row.pid) {
        return row
            .process_started
            .as_ref()
            .and_then(LosslessString::as_str)
            == Some(leader.started.as_str());
    }
    snapshot.iter().any(|item| i64::from(item.pgid) == row.pid)
}

fn signal(row: &Shell, force: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        let pid = i32::try_from(row.pid).map_err(io::Error::other)?;
        if pid <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid shell PID",
            ));
        }
        if unsafe { libc::kill(-pid, if force { libc::SIGKILL } else { libc::SIGTERM }) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(error);
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = (row, force);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "POSIX shell reconciliation is unavailable on Windows",
        ))
    }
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

    #[compio::test]
    async fn unavailable_group_observation_does_not_confirm_orphan_exit() {
        let shell = Shell {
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
        };
        let exited = group_exited(&shell, Duration::from_millis(10), || async {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .await;
        assert_eq!(exited.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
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
