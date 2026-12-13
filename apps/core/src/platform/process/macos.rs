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
mod tests {
    use crate::platform::shell::ledger;
    use std::time::Duration;
    use ycoding_store::{
        TableSpec,
        resources::{Shell, ShellTable},
    };

    const DENIED: i32 = 2_100_000_001;
    const INACCESSIBLE: i32 = 2_100_000_002;
    const GONE: i32 = 2_100_000_003;
    const MOVED: i32 = 2_100_000_004;

    pub(super) mod libc {
        use super::{DENIED, GONE, INACCESSIBLE, MOVED};
        pub(crate) use ::libc::*;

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
                GONE => ESRCH,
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
