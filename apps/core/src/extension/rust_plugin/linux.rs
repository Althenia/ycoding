use super::{Declaration, Refusal};
use crate::harness::approvals::Approvals;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const BUBBLEWRAP: &str = "/usr/bin/bwrap";
const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;

/// Initial support is a zero-capability, self-contained executable. Its entry
/// point receives only the declared initialization export name.
pub(super) fn initialize(
    declaration: &Declaration<'_>,
    approvals: &Approvals,
    artifact: &[u8],
) -> Result<(), Refusal> {
    if artifact.len() > MAX_ARTIFACT_BYTES {
        return Err(Refusal::InvalidArtifact);
    }
    declaration.check_approval(approvals, artifact)?;
    if !declaration.capabilities.is_empty()
        || !declaration.config.is_empty()
        || !declaration.hooks.is_empty()
        || !declaration.tools.is_empty()
    {
        return Err(Refusal::ConfinementUnavailable);
    }
    invoke(artifact, declaration.init, None).map(|_| ())
}

pub(super) fn initialize_file(
    declaration: &Declaration<'_>,
    approvals: &Approvals,
    path: &Path,
) -> Result<(), Refusal> {
    initialize(declaration, approvals, &read_artifact(path)?)
}

pub(super) fn read_artifact(path: &Path) -> Result<Vec<u8>, Refusal> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Refusal::InvalidArtifact)?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(Refusal::InvalidArtifact);
    }
    let mut artifact = Vec::new();
    file.take(MAX_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut artifact)
        .map_err(|_| Refusal::InvalidArtifact)?;
    Ok(artifact)
}

pub(super) fn invoke(
    artifact: &[u8],
    export: &str,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, Refusal> {
    if artifact.len() > MAX_ARTIFACT_BYTES {
        return Err(Refusal::InvalidArtifact);
    }
    launch(artifact, export, input).map_err(|_| Refusal::ConfinementUnavailable)
}

const MAX_MESSAGE: usize = 64 * 1024;

fn launch(artifact: &[u8], export: &str, input: Option<&[u8]>) -> io::Result<Vec<u8>> {
    let metadata = fs::metadata(Path::new(BUBBLEWRAP))?;
    if !metadata.is_file() || metadata.uid() != 0 || metadata.mode() & 0o6022 != 0 {
        return Err(io::Error::other("untrusted bubblewrap installation"));
    }

    // The sandbox copies only the sealed approved bytes into its private mount.
    let binary = sealed(artifact)?;
    let filter = syscall_filter()?;
    let filter_fd = filter.as_raw_fd();
    let binary_fd = binary.as_raw_fd();
    let (stdin, stdout, mut response) = match input {
        Some(input) if input.len() <= MAX_MESSAGE => {
            let response = memory_file()?;
            (
                Stdio::from(sealed(input)?),
                Stdio::from(response.try_clone()?),
                Some(response),
            )
        }
        Some(_) => return Err(io::Error::other("plugin request exceeds the size limit")),
        None => (Stdio::null(), Stdio::null(), None),
    };
    let mut command = Command::new(BUBBLEWRAP);
    command
        .env_clear()
        .stdin(stdin)
        .stdout(stdout)
        .stderr(Stdio::null())
        .args([
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-uts",
            "--new-session",
            "--die-with-parent",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--perms",
            "0555",
            "--ro-bind-data",
            &binary_fd.to_string(),
            "/plugin",
            "--remount-ro",
            "/",
            "--chdir",
            "/",
            "--seccomp",
            &filter_fd.to_string(),
            "--",
            "/plugin",
            export,
        ]);
    unsafe {
        command.pre_exec(move || {
            // Keep Rust's exec-error pipe usable until exec while ensuring no
            // unrelated runtime descriptors are available to the launcher.
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(filter_fd, libc::F_SETFD, 0) < 0
                || libc::fcntl(binary_fd, libc::F_SETFD, 0) < 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            for (resource, limit) in [
                (libc::RLIMIT_AS, 256 * 1024 * 1024),
                (libc::RLIMIT_CPU, 2),
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_FSIZE, MAX_ARTIFACT_BYTES as libc::rlim_t),
            ] {
                let bound = libc::rlimit {
                    rlim_cur: limit,
                    rlim_max: limit,
                };
                let mut existing = bound;
                if libc::getrlimit(resource, &mut existing) != 0 {
                    return Err(io::Error::last_os_error());
                }
                let bound = libc::rlimit {
                    rlim_cur: existing.rlim_cur.min(limit),
                    rlim_max: existing.rlim_max.min(limit),
                };
                if libc::setrlimit(resource, &bound) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop((filter, binary));
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut output = Vec::new();
                if let Some(response) = &mut response {
                    response.rewind()?;
                    response
                        .take(MAX_MESSAGE as u64 + 1)
                        .read_to_end(&mut output)?;
                    if output.len() > MAX_MESSAGE {
                        return Err(io::Error::other("plugin response exceeds the size limit"));
                    }
                }
                return Ok(output);
            }
            Ok(Some(_)) => return Err(io::Error::other("confined plugin did not succeed")),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => break Err(io::Error::other("confined plugin timed out")),
            Err(error) => break Err(error),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn memory_file() -> io::Result<File> {
    let fd = unsafe {
        libc::memfd_create(
            c"ycoding-plugin".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn sealed(bytes: &[u8]) -> io::Result<File> {
    let mut binary = memory_file()?;
    binary.write_all(bytes)?;
    binary.rewind()?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    if unsafe { libc::fcntl(binary.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(binary)
}

// Classic BPF understood by Bubblewrap's --seccomp. Unknown architectures and
// alternate ABI syscall numbers cannot inherit a permissive default.
#[cfg(target_arch = "x86_64")]
fn syscall_filter() -> io::Result<File> {
    const LOAD: u16 = 0x20;
    const EQUAL: u16 = 0x15;
    const RETURN: u16 = 0x06;
    const NATIVE_ARCH: u32 = 0xc000003e;
    const KILL_PROCESS: u32 = 0x80000000;
    const ALLOW: u32 = 0x7fff0000;
    const DENY: u32 = 0x00050000 | libc::EPERM as u32;
    let mut code = Vec::new();
    let mut instruction = |opcode: u16, yes, no, value: u32| {
        code.extend(opcode.to_ne_bytes());
        code.extend([yes, no]);
        code.extend(value.to_ne_bytes());
    };
    instruction(LOAD, 0, 0, 4);
    instruction(EQUAL, 1, 0, NATIVE_ARCH);
    instruction(RETURN, 0, 0, KILL_PROCESS);
    instruction(LOAD, 0, 0, 0);
    for syscall in [
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_newfstatat,
        libc::SYS_lseek,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_munmap,
        libc::SYS_brk,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_execve,
        libc::SYS_openat,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_arch_prctl,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_prlimit64,
        libc::SYS_getrandom,
        libc::SYS_futex,
        libc::SYS_poll,
        libc::SYS_ppoll,
        libc::SYS_sched_getaffinity,
        libc::SYS_getpid,
    ] {
        instruction(EQUAL, 0, 1, syscall as u32);
        instruction(RETURN, 0, 0, ALLOW);
    }
    instruction(RETURN, 0, 0, DENY);
    sealed(&code)
}

#[cfg(not(target_arch = "x86_64"))]
fn syscall_filter() -> io::Result<File> {
    Err(io::Error::other(
        "plugin syscall policy is unavailable for this architecture",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_descriptor_preserves_executable_bytes() {
        let mut artifact = sealed(b"approved").unwrap();
        assert_eq!(
            artifact.write_all(b"changed").unwrap_err().raw_os_error(),
            Some(libc::EPERM)
        );
        assert_eq!(
            artifact.set_len(0).unwrap_err().raw_os_error(),
            Some(libc::EPERM)
        );
        let mut actual = Vec::new();
        artifact.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, b"approved");
    }
}
