use super::{Identity, Managed, client_error, registration};
use compio::time::{sleep, timeout};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::ExitCode,
    time::Duration,
};
use ycoding_client::{Endpoint, Error};

const HELP: &str = "\
Usage: ycoding service <start|stop|restart|status|compact>

  start    Start the local managed runtime and wait until it is ready
  stop     Gracefully stop the registered runtime and wait for store shutdown
  restart  Stop the registered runtime and start the installed runtime
  status   Show the state of the local managed runtime
  compact  Compact the local store offline (stops and restarts the service if running)
";

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    let [arg] = args else {
        eprint!("{HELP}");
        return ExitCode::from(2);
    };
    let action = match arg.to_str() {
        Some("--help" | "-h") => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some(action @ ("start" | "stop" | "restart" | "status" | "compact")) => action,
        _ => {
            eprint!("{HELP}");
            return ExitCode::from(2);
        }
    };
    let result =
        compio::runtime::Runtime::new().and_then(|runtime| runtime.block_on(control(action)));
    let result = if matches!(action, "start" | "restart" | "status") {
        result.map_err(super::repair_hint)
    } else {
        result
    };
    match result {
        Ok(message) => {
            println!("{}", crate::terminal::safe(&message));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "ycoding service {action}: {}",
                crate::terminal::safe(&error.to_string())
            );
            ExitCode::FAILURE
        }
    }
}

struct Running {
    identity: Identity,
    endpoint: Endpoint,
    lease: File,
    health: u16,
}

enum State {
    Stopped(Option<Identity>),
    Running(Box<Running>),
}

async fn discover(managed: &Managed) -> io::Result<State> {
    let mut lease_path = managed.registration.as_os_str().to_owned();
    lease_path.push(".lock");
    let lease_path = Path::new(&lease_path);
    let snapshot = registration(&managed.registration).await?;
    let stale = if let Some(current) = snapshot {
        let endpoint = Endpoint::registered(&managed.registration).map_err(client_error)?;
        match endpoint.service_health(&current.epoch).await {
            Ok(health) => {
                // A copied registration authenticates the foreign runtime too. Check that
                // this PID actually has the selected profile's election file open.
                let lease = open_lease(lease_path)?.ok_or_else(unconfirmed_owner)?;
                if !held(&lease)? || !owns_lease(current.pid, lease_path, &lease).await? {
                    return Err(unconfirmed_owner());
                }
                if registration(&managed.registration).await?.as_ref() != Some(&current) {
                    return Err(registration_changed());
                }
                return Ok(State::Running(Box::new(Running {
                    identity: current,
                    endpoint,
                    lease,
                    health,
                })));
            }
            Err(Error::Transport("health connection refused")) => Some(current),
            Err(error) => {
                if registration(&managed.registration).await?.as_ref() != Some(&current) {
                    return Err(registration_changed());
                }
                return Err(client_error(error));
            }
        }
    } else {
        None
    };
    if let Some(lease) = open_lease(lease_path)?
        && held(&lease)?
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "the local service lease is held but no owner is reachable; retry after startup or shutdown",
        ));
    }
    if registration(&managed.registration).await? != stale {
        return Err(registration_changed());
    }
    Ok(State::Stopped(stale))
}

fn registration_changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "managed registration changed during discovery; retry",
    )
}

async fn control(action: &str) -> io::Result<String> {
    let managed = Managed::resolve().await?;
    let mut replaced = false;
    if action != "start" {
        return apply(&managed, action, &mut replaced).await;
    }
    timeout(super::START_TIMEOUT, async {
        loop {
            match apply(&managed, action, &mut replaced).await {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    sleep(Duration::from_millis(100)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .map_err(super::managed_readiness_timeout)?
}

pub(super) async fn retire_failed(managed: &Managed) -> io::Result<Option<Identity>> {
    match discover(managed).await? {
        State::Running(owner) if owner.health == 500 => {
            owner
                .endpoint
                .stop_service(&owner.identity.epoch)
                .await
                .map_err(client_error)?;
            wait_stopped(managed, &owner.identity, &owner.lease).await
        }
        _ => Err(registration_changed()),
    }
}

fn startup_failed() -> io::Error {
    io::Error::other(super::MANAGED_STARTUP_FAILED)
}

async fn apply(managed: &Managed, action: &str, replaced: &mut bool) -> io::Result<String> {
    let state = discover(managed).await?;
    if action == "compact" {
        let stopped = match state {
            State::Stopped(_) => None,
            State::Running(owner) => {
                owner
                    .endpoint
                    .stop_service(&owner.identity.epoch)
                    .await
                    .map_err(client_error)?;
                Some(wait_stopped(managed, &owner.identity, &owner.lease).await?)
            }
        };
        let compact_result = run_compact(&managed.bundle).await;
        if let Some(stale) = stopped {
            let restart = managed.start(stale.as_ref()).await;
            return match (compact_result, restart) {
                (Ok(summary), Ok(client)) => {
                    let pid = client.pid();
                    client.shutdown().await.map_err(client_error)?;
                    Ok(format!("{summary}\nManaged runtime restarted (PID {pid})"))
                }
                (Ok(summary), Err(restart_error)) => Err(io::Error::other(format!(
                    "{summary}, but failed to restart managed runtime: {restart_error}"
                ))),
                (Err(compact_error), Ok(client)) => {
                    let _ = client.shutdown().await;
                    Err(compact_error)
                }
                (Err(compact_error), Err(restart_error)) => Err(io::Error::other(format!(
                    "{compact_error}; also failed to restart managed runtime: {restart_error}"
                ))),
            };
        }
        return compact_result;
    }
    let (previous, verb) = match state {
        State::Stopped(_) if matches!(action, "status" | "stop") => {
            return Ok("Managed runtime already stopped".into());
        }
        State::Stopped(previous) => (previous, "started"),
        State::Running(owner)
            if action == "status" || action == "start" && (owner.health != 500 || *replaced) =>
        {
            if owner.health == 500 {
                return Err(startup_failed());
            }
            if action == "start" {
                let client = managed.authenticate(&owner.identity).await?;
                client.shutdown().await.map_err(client_error)?;
            } else if owner.health != 200 {
                return Err(io::Error::other(
                    "managed runtime is not ready (starting, stopping, or stalled); retry or use service restart",
                ));
            }
            return Ok(format!(
                "Managed runtime already running at {} (PID {})",
                owner.identity.snapshot["url"].as_str().unwrap_or_default(),
                owner.identity.pid
            ));
        }
        State::Running(owner) => {
            let failed = action == "start";
            *replaced = true;
            let stopped = async {
                owner
                    .endpoint
                    .stop_service(&owner.identity.epoch)
                    .await
                    .map_err(client_error)?;
                wait_stopped(managed, &owner.identity, &owner.lease).await
            }
            .await;
            let stale = match stopped {
                Err(_) if failed => {
                    if registration(&managed.registration).await?.as_ref() != Some(&owner.identity)
                    {
                        return Err(registration_changed());
                    }
                    return Err(startup_failed());
                }
                stopped => stopped?,
            };
            if action == "stop" {
                return Ok("Managed runtime stopped".into());
            }
            (stale, "restarted")
        }
    };
    let client = managed.start(previous.as_ref()).await?;
    let pid = client.pid();
    client.shutdown().await.map_err(client_error)?;
    Ok(format!("Managed runtime {verb} (PID {pid})"))
}

async fn run_compact(bundle: &super::Bundle) -> io::Result<String> {
    let mut command = compio::process::Command::new(&bundle.runtime);
    command
        .arg("compact")
        .env("YCODING_VERSION", super::VERSION)
        .env("YCODING_CHANNEL", super::CHANNEL)
        .stdin(std::process::Stdio::null())
        .unwrap()
        .stdout(std::process::Stdio::piped())
        .unwrap()
        .stderr(std::process::Stdio::piped())
        .unwrap();
    let child = command.spawn()?;
    let output = child.wait_with_output().await?;
    if output.status.success() {
        let message = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if message.is_empty() {
            Ok("Store compacted".into())
        } else {
            Ok(message)
        }
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(io::Error::other("store compaction failed"))
        } else {
            Err(io::Error::other(stderr))
        }
    }
}

fn open_lease(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) if file.metadata()?.is_file() && file.metadata()?.nlink() == 1 => Ok(Some(file)),
        Ok(_) => Err(unconfirmed_owner()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn held(file: &File) -> io::Result<bool> {
    match file.try_lock_shared() {
        Ok(()) => file.unlock().map(|()| false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

fn unconfirmed_owner() -> io::Error {
    io::Error::other("cannot confirm the registered PID owns this profile's managed service lease")
}

#[cfg(target_os = "linux")]
async fn owns_lease(pid: u64, _: &Path, file: &File) -> io::Result<bool> {
    let lease = file.metadata()?;
    for fd in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
        if let Ok(entry) = fd?.path().metadata()
            && entry.dev() == lease.dev()
            && entry.ino() == lease.ino()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
async fn owns_lease(pid: u64, path: &Path, _: &File) -> io::Result<bool> {
    let mut command = compio::process::Command::new("/usr/sbin/lsof");
    command
        .args(["-nP", "-a", "-p", &pid.to_string(), "-Fp"])
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .unwrap()
        .stderr(std::process::Stdio::null())
        .unwrap();
    let child = command.spawn()?;
    let child_pid = child.id();
    let output = match timeout(super::CONNECT_TIMEOUT, child.wait_with_output()).await {
        Ok(result) => result?,
        Err(_) => {
            unsafe {
                libc::kill(child_pid as libc::pid_t, libc::SIGKILL);
            }
            return Err(io::Error::other(
                "timed out checking the managed service lease owner",
            ));
        }
    };
    Ok(output.status.success()
        && output
            .stdout
            .split(|byte| *byte == b'\n')
            .any(|line| line == format!("p{pid}").as_bytes()))
}

/// Waits until the owner releases its election lease. The lease, not the registration file,
/// proves the owner retired: a forced or abnormal exit releases it but leaves the registration
/// behind, so this returns that stale registration for the next start to replace.
async fn wait_stopped(
    managed: &Managed,
    expected: &Identity,
    lease: &File,
) -> io::Result<Option<Identity>> {
    timeout(Duration::from_secs(120), async {
        loop {
            match registration(&managed.registration).await? {
                Some(next) if &next != expected => return Err(io::Error::other(
                    "another runtime now owns the registration; retry to select it")),
                current if !held(lease)? => return Ok(current),
                _ => sleep(Duration::from_millis(100)).await,
            }
        }
    }).await.map_err(|_| io::Error::other("shutdown timed out waiting for the managed registration and service lease to be released"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::unix::{Bundle, random_hex};
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
    };

    #[compio::test]
    async fn stop_finishes_on_lease_release_despite_a_stale_registration() {
        let root = std::env::temp_dir().join(format!("ycoding-stopped-{}", random_hex().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let managed = Managed {
            registration: root.join("service.json"),
            bundle: Bundle {
                runtime: root.join("runtime"),
                frontend: root.join("frontend"),
            },
            initial: true,
        };
        std::fs::write(
            &managed.registration,
            serde_json::json!({
                "id": "owner-a", "pid": 101, "version": "fixture", "password": "synthetic",
                "url": "http://127.0.0.1:9"
            })
            .to_string(),
        )
        .unwrap();
        let lease_path = root.join("service.json.lock");
        let owner = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lease_path)
            .unwrap();
        owner.lock().unwrap();
        let expected = registration(&managed.registration).await.unwrap().unwrap();
        let lease = open_lease(&lease_path).unwrap().unwrap();

        let exited = async {
            sleep(Duration::from_millis(300)).await;
            drop(owner);
        };
        let (stale, ()) = timeout(Duration::from_secs(5), async {
            futures_util::join!(wait_stopped(&managed, &expected, &lease), exited)
        })
        .await
        .expect("a released lease proves the owner retired");
        assert!(stale.unwrap().as_ref() == Some(&expected));

        std::fs::remove_file(&managed.registration).unwrap();
        let withdrawn = timeout(
            Duration::from_secs(5),
            wait_stopped(&managed, &expected, &lease),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(withdrawn.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[compio::test]
    async fn discovery_retries_a_replaced_registration_but_preserves_stable_auth_failures() {
        let root =
            std::env::temp_dir().join(format!("ycoding-discovery-{}", random_hex().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let managed = Managed {
            registration: root.join("service.json"),
            bundle: Bundle {
                runtime: root.join("runtime"),
                frontend: root.join("frontend"),
            },
            initial: true,
        };
        let listener = compio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let mut owner = serde_json::json!({
            "id": "owner-a", "pid": 101, "version": "fixture", "password": "synthetic",
            "url": format!("http://{}", listener.local_addr().unwrap())
        });
        std::fs::write(&managed.registration, owner.to_string()).unwrap();
        for replace in [true, false] {
            let peer = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let BufResult(res, _) = socket.read(Vec::with_capacity(1024)).await;
                assert!(res.unwrap() > 0);
                if replace {
                    owner["id"] = "owner-b".into();
                    let next = root.join("next.json");
                    std::fs::write(&next, owner.to_string()).unwrap();
                    std::fs::rename(next, &managed.registration).unwrap();
                }
                socket
                    .write_all(
                        b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .0
                    .unwrap();
            };
            let (result, ()) = timeout(Duration::from_secs(10), async {
                futures_util::join!(discover(&managed), peer)
            })
            .await
            .unwrap();
            let error = result.err().expect("health must reject the request");
            if replace {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
            } else {
                assert_eq!(error.to_string(), Error::Authentication.to_string());
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
