#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub resident_bytes: u64,
    pub threads: usize,
    pub descriptors: usize,
}

impl std::fmt::Display for Sample {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "rss={:.1}MiB threads={} fds={}",
            self.resident_bytes as f64 / 1_048_576.0,
            self.threads,
            self.descriptors
        )
    }
}

#[cfg(target_os = "macos")]
pub fn sample(pid: u32) -> Sample {
    let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        )
    };
    assert_eq!(read, size, "task info for {pid}");
    let task = unsafe { task.assume_init() };
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        256
    ];
    let descriptors = loop {
        let bytes = i32::try_from(size_of_val(fds.as_slice())).unwrap();
        let read = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            )
        };
        assert!(read > 0 && read <= bytes, "descriptor list for {pid}");
        assert_eq!(read % libc::PROC_PIDLISTFD_SIZE, 0);
        if read < bytes {
            break (read / libc::PROC_PIDLISTFD_SIZE) as usize;
        }
        assert!(fds.len() <= 65536, "descriptor list exceeds test budget");
        fds.resize(fds.len() * 2, fds[0]);
    };
    Sample {
        resident_bytes: task.pti_resident_size,
        threads: task.pti_threadnum.try_into().unwrap(),
        descriptors,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn sample(pid: u32) -> Sample {
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    if proc.is_dir() {
        let status = std::fs::read_to_string(proc.join("status")).unwrap();
        let value = |key: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap()
        };
        return Sample {
            resident_bytes: value("VmRSS:") * 1024,
            threads: value("Threads:") as usize,
            descriptors: std::fs::read_dir(proc.join("fd")).unwrap().count(),
        };
    }
    let output = |program: &str, args: &[&str]| {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?} failed");
        String::from_utf8(output.stdout).unwrap()
    };
    let pid = pid.to_string();
    Sample {
        resident_bytes: output("ps", &["-o", "rss=", "-p", &pid])
            .trim()
            .parse::<u64>()
            .unwrap()
            * 1024,
        threads: output("ps", &["-M", "-p", &pid]).lines().count() - 1,
        descriptors: output(
            "lsof",
            &["-n", "-P", "-a", "-p", &pid, "-d", "0-65535", "-F", "f"],
        )
        .lines()
        .filter(|line| line.starts_with('f'))
        .count(),
    }
}
