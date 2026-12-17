use std::future::Future;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use compio::buf::BufResult;
use compio::io::AsyncRead as _;
use compio::process::{ChildStdin, Command};
use futures_channel::oneshot;
use futures_util::FutureExt as _;
use ring::rand::{SecureRandom, SystemRandom};
use see::sync as watch;
use serde::Deserialize;
use url::Url;

use crate::client::{Cancellation, ClientFuture, Endpoint};
use crate::resources::{Bundle, ResourceError, VerifiedRuntime};
use crate::runtime::{self, TaskHandle};

const READINESS_BYTES: usize = 1024;
const GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error(transparent)]
    Resource(#[from] ResourceError),
    #[error("Could not create private backend authentication.")]
    Random,
    #[error("Could not start the bundled backend. Reinstall Desktop or check its permissions.")]
    Spawn,
    #[error(
        "The private backend could not report a local endpoint. Check the local configuration and data store before retrying in Settings."
    )]
    Readiness,
    #[error(
        "The private backend stopped during startup. Check the local configuration and data store before retrying in Settings."
    )]
    Startup,
    #[error("The private backend stopped. Start my own backend to restart it.")]
    Stopped,
    #[error(
        "Could not confirm the private backend exited. Close Desktop before starting another backend."
    )]
    Unconfirmed,
}

pub trait Backend: Send + Sync {
    fn version(&self) -> &str;
    fn prepare(&self) -> ClientFuture<'_, Result<VerifiedRuntime, BackendError>>;
    fn spawn(&self, runtime: &VerifiedRuntime) -> Result<Spawned, BackendError>;
}

pub struct Spawned {
    pub process: Box<dyn OwnedProcess>,
    pub readiness: ClientFuture<'static, Result<Endpoint, BackendError>>,
}

pub trait OwnedProcess: Send {
    fn id(&self) -> u32;
    fn is_lost(&mut self) -> bool;
    fn lost(&mut self) -> ClientFuture<'_, ()>;
    fn retire(&mut self) -> ClientFuture<'_, Result<(), BackendError>>;
}

pub struct NativeBackend {
    bundle: Bundle,
}

impl NativeBackend {
    pub fn new(bundle: Bundle) -> Self {
        Self { bundle }
    }
}

impl Backend for NativeBackend {
    fn version(&self) -> &str {
        self.bundle.version()
    }

    fn prepare(&self) -> ClientFuture<'_, Result<VerifiedRuntime, BackendError>> {
        Box::pin(async {
            let runtime = self.bundle.verify().await?;
            #[cfg(target_os = "macos")]
            let runtime = runtime.with_login_environment().await;
            Ok(runtime)
        })
    }

    fn spawn(&self, runtime: &VerifiedRuntime) -> Result<Spawned, BackendError> {
        let mut entropy = [0u8; 32];
        SystemRandom::new()
            .fill(&mut entropy)
            .map_err(|_| BackendError::Random)?;
        let (left, right) = entropy.split_at(16);
        let password = format!(
            "{:032x}{:032x}",
            u128::from_ne_bytes(left.try_into().map_err(|_| BackendError::Random)?),
            u128::from_ne_bytes(right.try_into().map_err(|_| BackendError::Random)?)
        );
        let mut child = private_command(runtime, &password)
            .spawn()
            .map_err(|_| BackendError::Spawn)?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (exit_tx, exit) = watch::channel(None);
        let waiter = runtime::spawn(async move {
            let success = child
                .wait()
                .await
                .ok()
                .is_some_and(|status| status.success());
            let _ = exit_tx.send_replace(Some(success));
        });
        let drained = Cancellation::default();
        let completed = DrainEnded(drained.clone());
        let (reply, readiness) = oneshot::channel();
        let version = runtime.version().to_owned();
        let drain = runtime::spawn(async move {
            let _completed = completed;
            if let Some(mut stdout) = stdout {
                let mut line = Vec::new();
                let mut found = false;
                let mut read_error = false;
                let mut buf = Vec::with_capacity(READINESS_BYTES + 1);
                while !found && line.len() <= READINESS_BYTES {
                    buf.clear();
                    let BufResult(res, returned) = stdout.read(buf).await;
                    buf = returned;
                    match res {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            let limit = (READINESS_BYTES + 1).saturating_sub(line.len());
                            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                                line.extend_from_slice(&chunk[..(pos + 1).min(limit)]);
                                found = true;
                            } else {
                                line.extend_from_slice(&chunk[..n.min(limit)]);
                            }
                        }
                        Err(_) => {
                            read_error = true;
                            break;
                        }
                    }
                }
                let result = if read_error {
                    Err(BackendError::Readiness)
                } else {
                    parse_readiness(&line, password, pid, version)
                };
                let _ = reply.send(result);
                let mut sink = Vec::with_capacity(8192);
                loop {
                    sink.clear();
                    let BufResult(res, returned) = stdout.read(sink).await;
                    sink = returned;
                    match res {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
        });
        Ok(Spawned {
            process: Box::new(DirectChild {
                pid,
                stdin,
                exit,
                waiter: Some(waiter),
                successful_exit: None,
                drain: Some(drain),
                drained,
            }),
            readiness: Box::pin(async { readiness.await.map_err(|_| BackendError::Readiness)? }),
        })
    }
}

fn private_command(runtime: &VerifiedRuntime, password: &str) -> Command {
    let mut command = runtime.command();
    command
        .args(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
        .env("YCODING_PASSWORD", password)
        .stdin(Stdio::piped())
        .unwrap()
        .stdout(Stdio::piped())
        .unwrap();
    if runtime
        .executable()
        .ends_with("Contents/Resources/backend/ycoding-runtime")
        && let Some(contents) = runtime.executable().ancestors().nth(3)
    {
        command
            .arg("--frontend-executable")
            .arg(contents.join("MacOS/ycoding-desktop"));
    }
    command
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Readiness {
    url: String,
}

fn parse_readiness(
    line: &[u8],
    password: String,
    pid: u32,
    version: String,
) -> Result<Endpoint, BackendError> {
    if pid == 0 || line.len() > READINESS_BYTES || !line.ends_with(b"\n") {
        return Err(BackendError::Readiness);
    }
    let ready: Readiness = serde_json::from_slice(line).map_err(|_| BackendError::Readiness)?;
    let url = Url::parse(&ready.url).map_err(|_| BackendError::Readiness)?;
    let port = url
        .port_or_known_default()
        .filter(|&port| port != 0)
        .ok_or(BackendError::Readiness)?;
    if ready.url != format!("http://127.0.0.1:{port}") {
        return Err(BackendError::Readiness);
    }
    Ok(Endpoint::Private {
        origin: url,
        password,
        pid,
        version,
    })
}

struct DrainEnded(Cancellation);

impl Drop for DrainEnded {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct DirectChild {
    pid: u32,
    stdin: Option<ChildStdin>,
    exit: watch::Receiver<Option<bool>>,
    waiter: Option<TaskHandle<()>>,
    successful_exit: Option<bool>,
    drain: Option<TaskHandle<()>>,
    drained: Cancellation,
}

impl Drop for DirectChild {
    fn drop(&mut self) {
        if self.exit.borrow().is_none() {
            let _ = self.signal_kill();
            if let Some(waiter) = self.waiter.take() {
                waiter.detach();
            }
        }
    }
}

impl OwnedProcess for DirectChild {
    fn id(&self) -> u32 {
        self.pid
    }

    fn is_lost(&mut self) -> bool {
        self.pid == 0 || self.drained.is_cancelled() || self.exit.borrow().is_some()
    }

    fn lost(&mut self) -> ClientFuture<'_, ()> {
        Box::pin(async {
            let mut exit = self.exit.clone();
            let mut exited = std::pin::pin!(
                async move {
                    let _ = exit.wait_for(Option::is_some).await;
                }
                .fuse()
            );
            let mut drained = std::pin::pin!(self.drained.cancelled().fuse());
            futures_util::select_biased! {
                _ = exited => {},
                _ = drained => {},
            }
        })
    }

    fn retire(&mut self) -> ClientFuture<'_, Result<(), BackendError>> {
        Box::pin(async {
            retire_child(self).await?;
            if let Some(waiter) = self.waiter.take() {
                let _ = waiter.await;
            }
            if let Some(drain) = self.drain.take() {
                drain.abort();
                let _ = drain.await;
            }
            if self.successful_exit == Some(false) {
                Err(BackendError::Stopped)
            } else {
                Ok(())
            }
        })
    }
}

trait ChildControl {
    fn close_stdin(&mut self);
    fn wait_grace(&mut self) -> impl Future<Output = bool> + Send;
    fn terminate(&mut self);
    fn kill(&mut self);
}

async fn retire_child(child: &mut impl ChildControl) -> Result<(), BackendError> {
    child.close_stdin();
    if child.wait_grace().await {
        return Ok(());
    }
    child.terminate();
    if child.wait_grace().await {
        return Ok(());
    }
    child.kill();
    if child.wait_grace().await {
        return Ok(());
    }
    Err(BackendError::Unconfirmed)
}

impl ChildControl for DirectChild {
    fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    async fn wait_grace(&mut self) -> bool {
        let mut exit = self.exit.clone();
        if let Ok(Ok(Some(success))) = runtime::timeout(GRACE, async move {
            exit.wait_for(Option::is_some).await.map(|value| *value)
        })
        .await
        {
            self.successful_exit = Some(success);
            true
        } else {
            false
        }
    }

    fn terminate(&mut self) {
        let _ = self.signal_term();
    }

    fn kill(&mut self) {
        let _ = self.signal_kill();
    }
}

impl DirectChild {
    #[cfg(unix)]
    fn signal(&mut self, signal: libc::c_int) -> io::Result<()> {
        if self.exit.borrow().is_some() {
            return Ok(());
        }
        let pid = libc::pid_t::try_from(self.pid)
            .ok()
            .filter(|&pid| pid > 0)
            .ok_or_else(|| io::Error::other("missing owned child"))?;
        let sent = unsafe { libc::kill(pid, signal) };
        if sent == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(unix)]
    fn signal_term(&mut self) -> io::Result<()> {
        self.signal(libc::SIGTERM)
    }

    #[cfg(unix)]
    fn signal_kill(&mut self) -> io::Result<()> {
        self.signal(libc::SIGKILL)
    }

    #[cfg(not(unix))]
    fn signal_term(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TERM unavailable",
        ))
    }

    #[cfg(not(unix))]
    fn signal_kill(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "KILL unavailable",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_backend_uses_the_frontend_in_its_verified_desktop_bundle() {
        let runtime = VerifiedRuntime::fixture_at(
            "/synthetic/YCoding Desktop.app/Contents/Resources/backend/ycoding-runtime".into(),
            "0.14.0",
            "synthetic",
        );
        let command = private_command(&runtime, "synthetic-auth");
        let args = command.get_args().collect::<Vec<_>>();
        assert!(args.ends_with(&[
            std::ffi::OsStr::new("--frontend-executable"),
            std::ffi::OsStr::new("/synthetic/YCoding Desktop.app/Contents/MacOS/ycoding-desktop")
        ]));
    }
    #[test]
    fn lifecycle_private_command_and_readiness_use_only_the_owned_lease() {
        let runtime = VerifiedRuntime::fixture("0.14.0", "synthetic");
        let command = private_command(&runtime, "synthetic-auth");
        assert_eq!(command.get_program(), runtime.executable().as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"]
        );
        let env: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_str().unwrap(),
                    value.map(|value| value.to_str().unwrap()),
                )
            })
            .collect();
        assert_eq!(env["YCODING_PASSWORD"], Some("synthetic-auth"));
        assert_eq!(env["YCODING_CHANNEL"], Some("synthetic"));
        assert_eq!(env["YCODING_SERVER_PASSWORD"], None);
        assert_eq!(env["YCODING_VERSION"], None);

        let endpoint = parse_readiness(
            b"{\"url\":\"http://127.0.0.1:43210\"}\n",
            "synthetic-auth".into(),
            42,
            "0.14.0".into(),
        )
        .unwrap();
        let Endpoint::Private {
            origin,
            password,
            pid,
            version,
        } = endpoint
        else {
            panic!("expected private endpoint");
        };
        assert_eq!(origin.as_str(), "http://127.0.0.1:43210/");
        assert_eq!(
            (password.as_str(), pid, version.as_str()),
            ("synthetic-auth", 42, "0.14.0")
        );
        assert_eq!(
            parse_readiness(
                b"{\"url\":\"http://127.0.0.1:43210\"}\n",
                "synthetic-auth".into(),
                0,
                "0.14.0".into(),
            )
            .err(),
            Some(BackendError::Readiness)
        );
        for invalid in [
            b"{\"url\":\"http://127.0.0.1:43210\"}".as_slice(),
            b"{\"url\":\"http://127.0.0.1:43210\",\"pid\":42}\n",
            b"{\"url\":\"http://127.0.0.1:0\"}\n",
            b"{\"url\":\"http://localhost:43210\"}\n",
            b"{\"url\":\"https://127.0.0.1:43210\"}\n",
            b"{\"url\":\"http://127.0.0.1:43210/path\"}\n",
            b"{\"url\":\"http://user:secret@127.0.0.1:43210\"}\n",
            b"{\"url\":\"http://127.0.0.1:43210\"}\n{}\n",
            &[b' '; READINESS_BYTES + 1],
        ] {
            assert_eq!(
                parse_readiness(invalid, "synthetic-auth".into(), 42, "0.14.0".into()).err(),
                Some(BackendError::Readiness)
            );
        }
    }

    struct ScriptedChild {
        actions: Vec<&'static str>,
        confirmations: std::vec::IntoIter<bool>,
    }

    impl ChildControl for ScriptedChild {
        fn close_stdin(&mut self) {
            self.actions.push("EOF");
        }
        async fn wait_grace(&mut self) -> bool {
            self.actions.push("wait");
            self.confirmations.next().unwrap()
        }
        fn terminate(&mut self) {
            self.actions.push("TERM");
        }
        fn kill(&mut self) {
            self.actions.push("KILL");
        }
    }

    #[compio::test]
    async fn lifecycle_private_retirement_has_separate_bounded_signal_and_wait_stages() {
        for (confirmations, actions, result) in [
            (vec![true], vec!["EOF", "wait"], Ok(())),
            (
                vec![false, true],
                vec!["EOF", "wait", "TERM", "wait"],
                Ok(()),
            ),
            (
                vec![false, false, true],
                vec!["EOF", "wait", "TERM", "wait", "KILL", "wait"],
                Ok(()),
            ),
            (
                vec![false, false, false],
                vec!["EOF", "wait", "TERM", "wait", "KILL", "wait"],
                Err(BackendError::Unconfirmed),
            ),
        ] {
            let mut child = ScriptedChild {
                actions: Vec::new(),
                confirmations: confirmations.into_iter(),
            };
            assert_eq!(retire_child(&mut child).await, result);
            assert_eq!(child.actions, actions);
        }
    }
}
