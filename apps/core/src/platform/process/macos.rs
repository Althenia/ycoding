use super::Member;
use std::io;

fn pids(group: u32) -> io::Result<Vec<i32>> {
    let group = i32::try_from(group).map_err(io::Error::other)?;
    let mut pids = vec![0; 32];
    loop {
        let bytes = size_of_val(pids.as_slice()) as i32;
        let count = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), bytes) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < pids.len() {
            pids.truncate(count as usize);
            return Ok(pids);
        }
        if pids.len() >= 131_072 {
            return Err(io::Error::other("Process list exceeded its entry limit"));
        }
        pids.resize(pids.len() * 2, 0);
    }
}

fn read(pid: u32, memory: bool, group: Option<u32>) -> io::Result<Option<libc::proc_taskallinfo>> {
    let mut info: libc::proc_taskallinfo = unsafe { std::mem::zeroed() };
    let (flavor, buffer, bytes) = if memory {
        (
            libc::PROC_PIDTASKALLINFO,
            (&raw mut info).cast(),
            size_of_val(&info),
        )
    } else {
        (
            libc::PROC_PIDTBSDINFO,
            (&raw mut info.pbsd).cast(),
            size_of_val(&info.pbsd),
        )
    };
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    let count = unsafe { libc::proc_pidinfo(pid, flavor, 0, buffer, bytes as i32) };
    if count <= 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        if error.kind() == io::ErrorKind::PermissionDenied
            && let Some(group) = group.filter(|group| *group != pid as u32)
        {
            let current = unsafe { libc::getpgid(pid) };
            if (current >= 0 && current as u32 != group)
                || (current < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
            {
                return Ok(None);
            }
        }
        return Err(error);
    }
    if count as usize != bytes || info.pbsd.pbi_pid != pid as u32 {
        return Err(io::Error::other("Invalid process information"));
    }
    Ok((info.pbsd.pbi_status != libc::SZOMB).then_some(info))
}

fn started(seconds: u64, micros: u64) -> io::Result<String> {
    if micros >= 1_000_000 {
        return Err(io::Error::other("Invalid process start time"));
    }
    chrono::DateTime::from_timestamp(seconds as i64, micros as u32 * 1000)
        .map(|time| time.format("%a %b %-d %T%.6f %Y").to_string())
        .ok_or_else(|| io::Error::other("Invalid process start time"))
}

pub(crate) fn member(pid: u32) -> io::Result<Option<Member>> {
    member_in(pid, None)
}

fn member_in(pid: u32, group: Option<u32>) -> io::Result<Option<Member>> {
    let Some(info) = read(pid, false, group)? else {
        return Ok(None);
    };
    Ok(Some(Member {
        pid,
        pgid: info.pbsd.pbi_pgid,
        started: started(info.pbsd.pbi_start_tvsec, info.pbsd.pbi_start_tvusec)?,
    }))
}

pub(crate) fn group(leader: u32) -> io::Result<Vec<Member>> {
    let mut members = Vec::new();
    for pid in pids(leader)? {
        if pid > 0
            && let Some(process) = member_in(pid as u32, Some(leader))?
        {
            members.push(process);
        }
    }
    if !members.iter().any(|m| m.pid == leader)
        && let Some(process) = member(leader)?
    {
        members.push(process);
    }
    Ok(members)
}

pub(crate) async fn members(pid: u32, grouped: bool) -> io::Result<Vec<Member>> {
    crate::exec::spawn_blocking(move || {
        if grouped {
            group(pid)
        } else {
            Ok(member(pid)?.into_iter().collect())
        }
    })
    .await
    .map_err(io::Error::other)?
}

pub(super) fn alive(pid: u32) -> io::Result<bool> {
    Ok(read(pid, false, None)?.is_some())
}

pub(super) async fn memory(leader: u32) -> io::Result<Option<(String, u64)>> {
    crate::exec::spawn_blocking(move || {
        let mut identity = None;
        let mut kib = 0;
        for pid in pids(leader)? {
            if pid > 0
                && let Some(info) = read(pid as u32, true, Some(leader))?
                && info.pbsd.pbi_pgid == leader
            {
                if info.pbsd.pbi_pid == leader {
                    identity = Some(started(
                        info.pbsd.pbi_start_tvsec,
                        info.pbsd.pbi_start_tvusec,
                    )?);
                }
                kib += info.ptinfo.pti_resident_size / 1024;
            }
        }
        Ok(identity.map(|start| (start, kib)))
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(test)]
use tests::libc;

#[cfg(test)]
pub(crate) mod tests {
    use crate::platform::shell::ledger;
    use std::time::Duration;
    use ycoding_store::{
        TableSpec,
        resources::{Shell, ShellTable},
    };

    pub(crate) const DENIED: i32 = 2_100_000_001;
    const INACCESSIBLE: i32 = 2_100_000_002;
    pub(crate) const GONE: i32 = 2_100_000_003;
    const MOVED: i32 = 2_100_000_004;
    const TRANSIENT: i32 = 2_100_000_005;
    const REUSED: i32 = 2_100_000_006;
    const SURVIVOR: i32 = 2_100_000_007;
    const LEADER: i32 = 2_100_000_008;
    const DESCENDANT: i32 = 2_100_000_009;
    static LAST_SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static CHANGED_BIRTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static SIGNALS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub(crate) mod libc {
        use super::{
            CHANGED_BIRTH, DENIED, DESCENDANT, GONE, INACCESSIBLE, LAST_SIGNAL, LEADER, MOVED,
            REUSED, SIGNALS, SURVIVOR, TRANSIENT, VISIBLE,
        };
        pub(crate) use ::libc::*;
        use std::sync::atomic::Ordering::SeqCst;

        pub(crate) unsafe fn kill(target: i32, signal: i32) -> i32 {
            if target == -LEADER {
                assert!(matches!(
                    (LAST_SIGNAL.swap(signal, SeqCst), signal),
                    (0, SIGTERM) | (SIGTERM, SIGKILL)
                ));
                return 0;
            }
            if target != -REUSED {
                return unsafe { ::libc::kill(target, signal) };
            }
            assert_eq!(signal, SIGTERM);
            SIGNALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            unsafe { *__error() = EPERM };
            -1
        }

        pub(crate) unsafe fn getpgid(pid: i32) -> i32 {
            if pid == MOVED {
                return MOVED;
            }
            unsafe { ::libc::getpgid(pid) }
        }

        pub(crate) unsafe fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buffer: *mut c_void,
            bytes: i32,
        ) -> i32 {
            let errno = match pid {
                DENIED => EPERM,
                INACCESSIBLE | MOVED => EACCES,
                TRANSIENT if VISIBLE.load(std::sync::atomic::Ordering::Acquire) => ESRCH,
                TRANSIENT => EPERM,
                GONE | REUSED => ESRCH,
                LEADER if LAST_SIGNAL.load(SeqCst) != 0 => ESRCH,
                SURVIVOR | LEADER | DESCENDANT => {
                    assert_eq!(
                        (flavor, arg, bytes),
                        (PROC_PIDTBSDINFO, 0, size_of::<proc_bsdinfo>() as i32)
                    );
                    let info = unsafe { &mut *buffer.cast::<proc_bsdinfo>() };
                    info.pbi_pid = pid as u32;
                    info.pbi_pgid = if pid == SURVIVOR { REUSED } else { LEADER } as u32;
                    info.pbi_start_tvsec = if pid == DESCENDANT
                        && LAST_SIGNAL.load(SeqCst) == SIGTERM
                        && CHANGED_BIRTH.load(SeqCst)
                    {
                        11
                    } else {
                        10
                    };
                    return bytes;
                }
                _ => return unsafe { ::libc::proc_pidinfo(pid, flavor, arg, buffer, bytes) },
            };
            let expected = match flavor {
                PROC_PIDTBSDINFO => size_of::<proc_bsdinfo>(),
                PROC_PIDTASKALLINFO => size_of::<proc_taskallinfo>(),
                _ => panic!("unexpected process info flavor {flavor}"),
            };
            assert_eq!((arg, bytes), (0, expected as i32));
            assert!(!buffer.is_null());
            unsafe { *__error() = errno };
            0
        }

        pub(crate) unsafe fn proc_listpgrppids(group: i32, buffer: *mut c_void, bytes: i32) -> i32 {
            if group == LEADER {
                assert!(bytes >= 2 * size_of::<i32>() as i32);
                unsafe {
                    buffer.cast::<i32>().write(DESCENDANT);
                    buffer.cast::<i32>().add(1).write(LEADER);
                }
                return match LAST_SIGNAL.load(SeqCst) {
                    0 => 2,
                    SIGTERM => 1,
                    SIGKILL => 0,
                    _ => unreachable!(),
                };
            }
            if group == REUSED {
                assert!(bytes >= size_of::<i32>() as i32);
                unsafe { buffer.cast::<i32>().write(SURVIVOR) };
                return 1;
            }
            if !matches!(group, DENIED | INACCESSIBLE | GONE) {
                return unsafe { ::libc::proc_listpgrppids(group, buffer, bytes) };
            }
            assert!(bytes >= 2 * size_of::<i32>() as i32);
            unsafe { buffer.cast::<i32>().write(group) };
            if group == GONE {
                unsafe { buffer.cast::<i32>().add(1).write(MOVED) };
                return 2;
            }
            1
        }
    }

    #[test]
    fn native_start_matches_normalized_utc_lstart() {
        assert_eq!(
            super::started(0, 0).unwrap(),
            "Thu Jan 1 00:00:00.000000 1970"
        );
        assert_eq!(
            super::started(864_000, 123).unwrap(),
            "Sun Jan 11 00:00:00.000123 1970"
        );
    }

    #[compio::test]
    async fn ownership_only_esrch_confirms_absence() {
        let pid = GONE as u32;
        assert_eq!(super::member(pid).unwrap(), None);
        assert!(!super::alive(pid).unwrap());
        assert!(super::group(pid).unwrap().is_empty());
        assert_eq!(super::memory(pid).await.unwrap(), None);
        assert!(ledger::processes([pid].into()).await.unwrap().is_empty());
    }

    #[compio::test]
    async fn ownership_denied_identity_is_not_absence() {
        for (pid, errno) in [(DENIED, libc::EPERM), (INACCESSIBLE, libc::EACCES)] {
            let pid = pid as u32;
            let observations = [
                super::member(pid).err(),
                super::alive(pid).err(),
                super::group(pid).err(),
                super::memory(pid).await.err(),
                ledger::processes([pid].into()).await.err(),
            ];
            assert_eq!(
                observations.map(|err| err.and_then(|e| e.raw_os_error())),
                [Some(errno); 5]
            );
        }
    }

    #[compio::test]
    async fn startup_recovery_isolates_denied_owners_and_reobserves_before_settlement() {
        let store = crate::test_support::store();
        let client = store.client();
        let ledger = ledger::Ledger::new(client.clone());
        let denied = Shell {
            id: "shl_denied".into(),
            session_id: Some("ses_one".into()),
            pid: i64::from(GONE),
            process_started: Some("leader".into()),
            owner_pid: i64::from(TRANSIENT),
            owner_started: "owner".into(),
            notice_pending: 1,
            time_created: 1,
            time_lost: None,
            start_seq: -1,
        };
        let peer = Shell {
            id: "shl_peer".into(),
            session_id: Some("ses_two".into()),
            pid: 0,
            owner_pid: i64::from(GONE),
            ..denied.clone()
        };
        let pending = denied.clone();
        let independent = peer.clone();
        let changed = Shell {
            id: "shl_changed".into(),
            ..denied.clone()
        };
        let original = changed.clone();
        client
            .submit(move |tx| {
                ShellTable::insert(tx, &pending)?;
                ShellTable::insert(tx, &original)?;
                ShellTable::insert(tx, &independent)
            })
            .unwrap()
            .await
            .unwrap();
        let read = |row: &Shell| {
            client
                .snapshot()
                .unwrap()
                .get::<ShellTable>(&ShellTable::primary_key(row))
                .unwrap()
                .unwrap()
        };
        let (report, snapshot) = ledger.reconcile_and_snapshot(Duration::ZERO).await.unwrap();
        assert!(report.process_list_unavailable);
        assert!(report.signal_failures.is_empty());
        assert!(report.needs_retry());
        assert!(snapshot.is_none());
        assert_eq!(read(&denied), denied);
        assert!(
            read(&peer).time_lost.is_some(),
            "a denied owner blocked its peer"
        );
        let changed = Shell {
            time_created: 2,
            ..changed
        };
        let replacement = changed.clone();
        client
            .submit(move |tx| ShellTable::put(tx, &replacement))
            .unwrap()
            .await
            .unwrap();
        crate::session::store::Service::new(client.clone())
            .publish(ycoding_store::session::NewEvent {
                id: "evt_new_start".into(),
                aggregate_id: "ses_one".into(),
                type_: "session.execution.started.1".into(),
                created: 3,
                data: ycoding_schema::parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
            })
            .await
            .unwrap();
        VISIBLE.store(true, std::sync::atomic::Ordering::Release);
        let report = ledger.retry(&report, Duration::ZERO).await.unwrap();
        assert!(!report.process_list_unavailable);
        assert!(report.signal_failures.is_empty());
        assert!(!report.needs_retry());
        assert_eq!(read(&changed), changed);
        assert!(read(&denied).time_lost.is_some());
        assert_eq!(read(&denied).start_seq, -1);
        assert_eq!(ledger.lost_sessions().unwrap(), vec!["ses_two".into()]);
    }

    #[compio::test]
    async fn review_recovery_retry_protects_reused_groups_with_new_live_or_denied_claims() {
        let live = ledger::identify(std::process::id()).await.unwrap();
        let mut attempts = Vec::new();
        for (owner, started) in [
            (i64::from(live.pid), live.started),
            (i64::from(DENIED), "unknown".to_owned()),
        ] {
            let store = crate::test_support::store();
            let ledger = ledger::Ledger::new(store.client());
            let old = Shell {
                id: "shl_original".into(),
                session_id: None,
                pid: i64::from(REUSED),
                process_started: Some("original".into()),
                owner_pid: i64::from(GONE),
                owner_started: "gone".into(),
                notice_pending: 0,
                time_created: 1,
                time_lost: None,
                start_seq: -1,
            };
            let blocker = Shell {
                id: "shl_blocker".into(),
                owner_pid: i64::from(DENIED),
                ..old.clone()
            };
            let replacement = Shell {
                id: "shl_new".into(),
                process_started: Some("new".into()),
                owner_pid: owner,
                owner_started: started.into(),
                time_created: 2,
                ..old.clone()
            };
            let blocked = blocker.clone();
            let initial = old.clone();
            store
                .submit(move |tx| {
                    ShellTable::insert(tx, &initial)?;
                    ShellTable::insert(tx, &blocked)
                })
                .unwrap()
                .await
                .unwrap();
            let report = ledger.reconcile(Duration::ZERO).await.unwrap();
            assert!(report.needs_retry());
            let current = replacement.clone();
            store
                .submit(move |tx| {
                    tx.delete::<ShellTable>(&ShellTable::primary_key(&blocker))?;
                    ShellTable::insert(tx, &current)
                })
                .unwrap()
                .await
                .unwrap();
            let report = ledger.retry(&report, Duration::ZERO).await.unwrap();
            attempts.push(SIGNALS.swap(0, std::sync::atomic::Ordering::Relaxed));
            assert!(report.needs_retry());
            for row in [old, replacement] {
                assert_eq!(
                    store
                        .snapshot()
                        .unwrap()
                        .get::<ShellTable>(&ShellTable::primary_key(&row))
                        .unwrap(),
                    Some(row)
                );
            }
        }
        assert_eq!(attempts, [0, 0], "retry signalled a newly claimed group");
    }

    #[compio::test]
    async fn final_review_retry_escalates_only_for_a_verified_surviving_descendant() {
        use std::sync::atomic::Ordering::SeqCst;
        for changed in [true, false] {
            LAST_SIGNAL.store(0, SeqCst);
            CHANGED_BIRTH.store(changed, SeqCst);
            let store = crate::test_support::store();
            let ledger = ledger::Ledger::new(store.client());
            let row = Shell {
                id: "shl_survivor".into(),
                session_id: None,
                pid: i64::from(LEADER),
                process_started: Some(super::started(10, 0).unwrap().into()),
                owner_pid: i64::from(GONE),
                owner_started: "gone".into(),
                notice_pending: 0,
                time_created: 1,
                time_lost: None,
                start_seq: -1,
            };
            let blocker = Shell {
                id: "shl_hold".into(),
                owner_pid: i64::from(DENIED),
                ..row.clone()
            };
            let key = ShellTable::primary_key(&blocker);
            let original = row.clone();
            store
                .submit(move |tx| {
                    ShellTable::insert(tx, &original)?;
                    ShellTable::insert(tx, &blocker)
                })
                .unwrap()
                .await
                .unwrap();
            let deferred = ledger.reconcile(Duration::ZERO).await.unwrap();
            assert!(deferred.needs_retry());
            assert_eq!(LAST_SIGNAL.load(SeqCst), 0);
            store
                .submit(move |tx| tx.delete::<ShellTable>(&key))
                .unwrap()
                .await
                .unwrap();
            let report = ledger.retry(&deferred, Duration::ZERO).await.unwrap();
            assert_eq!(
                LAST_SIGNAL.load(SeqCst),
                if changed {
                    libc::SIGTERM
                } else {
                    libc::SIGKILL
                },
                "escalation must follow the exact surviving descendant"
            );
            assert_eq!(report.needs_retry(), changed);
            assert_eq!(
                store
                    .snapshot()
                    .unwrap()
                    .get::<ShellTable>(&ShellTable::primary_key(&row))
                    .unwrap(),
                changed.then_some(row)
            );
        }
    }

    #[compio::test]
    async fn ownership_unverified_orphan_keeps_pending_row() {
        let live = ledger::identify(std::process::id()).await.unwrap();
        for (owner, leader) in [
            (DENIED, GONE),
            (GONE, INACCESSIBLE),
            (live.pid as i32, DENIED),
        ] {
            let store = crate::test_support::store();
            let ledger = ledger::Ledger::new(store.client());
            let row = Shell {
                id: "shl_unverified".into(),
                session_id: Some("ses_unverified".into()),
                pid: i64::from(leader),
                process_started: Some("leader".into()),
                owner_pid: i64::from(owner),
                owner_started: live.started.as_str().into(),
                notice_pending: 1,
                time_created: 1,
                time_lost: None,
                start_seq: -1,
            };
            let key = ShellTable::primary_key(&row);
            let pending = row.clone();
            store
                .client()
                .submit(move |tx| ShellTable::insert(tx, &pending))
                .unwrap()
                .await
                .unwrap();
            let report = ledger.reconcile(Duration::ZERO).await.unwrap();
            let after = store
                .client()
                .snapshot()
                .unwrap()
                .get::<ShellTable>(&key)
                .unwrap();
            assert_eq!(after, Some(row));
            assert_eq!(report.process_list_unavailable, owner != live.pid as i32);
            assert!(report.signal_failures.is_empty());
        }
    }
}
