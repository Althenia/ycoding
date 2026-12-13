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

fn read(pid: u32, memory: bool) -> io::Result<Option<libc::proc_taskallinfo>> {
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
        if matches!(
            error.raw_os_error(),
            Some(libc::ESRCH | libc::EPERM | libc::EACCES)
        ) {
            return Ok(None);
        }
        return Err(error);
    }
    if count as usize != bytes || info.pbsd.pbi_pid != pid as u32 {
        return Err(io::Error::other("Invalid process information"));
    }
    Ok((info.pbsd.pbi_status != libc::SZOMB).then_some(info))
}

fn started(seconds: u64) -> io::Result<String> {
    chrono::DateTime::from_timestamp(seconds as i64, 0)
        .map(|time| time.format("%a %b %-d %T %Y").to_string())
        .ok_or_else(|| io::Error::other("Invalid process start time"))
}

pub(crate) fn member(pid: u32) -> io::Result<Option<Member>> {
    let Some(info) = read(pid, false)? else {
        return Ok(None);
    };
    Ok(Some(Member {
        pid,
        pgid: info.pbsd.pbi_pgid,
        started: started(info.pbsd.pbi_start_tvsec)?,
    }))
}

pub(crate) fn group(leader: u32) -> io::Result<Vec<Member>> {
    let mut members = Vec::new();
    for pid in pids(leader)? {
        if pid > 0
            && let Some(process) = member(pid as u32)?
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

pub(super) async fn members(pid: u32, grouped: bool) -> io::Result<Vec<Member>> {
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
    Ok(read(pid, false)?.is_some())
}

pub(super) async fn memory(leader: u32) -> io::Result<Option<(String, u64)>> {
    crate::exec::spawn_blocking(move || {
        let mut identity = None;
        let mut kib = 0;
        for pid in pids(leader)? {
            if pid > 0
                && let Some(info) = read(pid as u32, true)?
                && info.pbsd.pbi_pgid == leader
            {
                if info.pbsd.pbi_pid == leader {
                    identity = Some(started(info.pbsd.pbi_start_tvsec)?);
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
mod tests {
    #[test]
    fn native_start_matches_normalized_utc_lstart() {
        assert_eq!(super::started(0).unwrap(), "Thu Jan 1 00:00:00 1970");
        assert_eq!(super::started(864_000).unwrap(), "Sun Jan 11 00:00:00 1970");
    }

    #[test]
    fn inaccessible_foreign_process_is_treated_as_absent() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        assert_eq!(super::member(1).unwrap(), None);
        assert!(super::group(1).unwrap().is_empty());
        assert!(!super::alive(1).unwrap());
    }
}
