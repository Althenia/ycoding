use std::process::Command;

/// Resident memory, thread and open descriptor counts of one process, read from `/proc` where it
/// exists and from `ps` and `lsof` otherwise, so drift checks measure the same thing on macOS.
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
        let output = Command::new(program).args(args).output().unwrap();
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
