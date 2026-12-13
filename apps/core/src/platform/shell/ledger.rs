pub use super::super::process::Member as Process;
#[cfg(target_os = "macos")]
use super::super::process::macos;
use super::super::process::{self, GroupSystem, NativeGroupSystem, tree};
#[cfg(not(target_os = "macos"))]
use super::super::process::{Command, RunOptions};
#[cfg(not(target_os = "macos"))]
use std::io::Read;
use std::{
    collections::BTreeSet,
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
const STARTED_TYPE: &str = "session.execution.started.1";
const PAGE_SIZE: usize = 128;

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
async fn shell_processes(rows: &[Shell]) -> io::Result<Vec<Process>> {
    let owners = rows
        .iter()
        .filter_map(|row| valid_pid(row.owner_pid))
        .collect();
    processes(owners).await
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
        self.reconcile_with_system(grace, Arc::new(NativeGroupSystem))
            .await
    }

    async fn reconcile_with_system(
        &self,
        grace: Duration,
        system: Arc<dyn GroupSystem>,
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
        #[cfg(unix)]
        let mut work = crate::exec::JoinSet::new();
        let mut orphaned = Vec::new();
        for row in pending {
            if alive(&snapshot, Some(row.owner_pid), Some(&row.owner_started)) {
                continue;
            }
            let Some(pid) = valid_pid(row.pid).filter(|pid| *pid > 1) else {
                orphaned.push(row);
                continue;
            };
            if !cfg!(target_os = "macos") && !survivors(&row, &snapshot) {
                orphaned.push(row);
                continue;
            }
            #[cfg(windows)]
            {
                let _ = (pid, grace, &system);
                report.signal_failures.push((
                    row.id,
                    "POSIX shell reconciliation is unavailable on Windows".into(),
                ));
            }
            #[cfg(unix)]
            {
                let system = system.clone();
                work.spawn(async move {
                    let started = row
                        .process_started
                        .as_ref()
                        .and_then(LosslessString::as_str)
                        .map(str::to_owned);
                    let result = tree::Group::recorded(system, pid, started)
                        .escalate(process::KillOptions {
                            signal: process::KillSignal::Term,
                            force_kill_after: Some(grace),
                        })
                        .await;
                    (row, result)
                });
            }
        }
        #[cfg(unix)]
        while let Some(result) = work.join_next().await {
            let (row, result) = result.map_err(io::Error::other)?;
            match result {
                Ok(()) => orphaned.push(row),
                Err(tree::CleanupError::Observation(_)) => report.process_list_unavailable = true,
                Err(tree::CleanupError::Signal(error)) => {
                    report.signal_failures.push((row.id, error.to_string()))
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
                    for mut row in batch {
                        let primary = ShellTable::primary_key(&row);
                        if tx.get::<ShellTable>(&primary)?.as_ref() != Some(&row) {
                            continue;
                        }
                        if let Some(owner) = &row.session_id
                            && row.notice_pending != 0
                            && !terminal(tx.get::<TaskTable>(&key(owner))?)
                        {
                            row.time_lost = Some(super::super::now() as i64);
                            row.start_seq = latest_start(tx, owner)?;
                            ShellTable::put(tx, &row)?;
                        } else {
                            tx.delete::<ShellTable>(&primary)?;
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
