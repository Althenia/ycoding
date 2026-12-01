use std::future::Future;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use url::Url;

use crate::client::{Cancellation, ClientFuture, Endpoint};
use crate::resources::{Bundle, ResourceError, VerifiedRuntime};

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
        Box::pin(async { Ok(self.bundle.verify().await?) })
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
        let pid = child.id().unwrap_or(0);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let drained = Cancellation::default();
        let completed = DrainEnded(drained.clone());
        let (reply, readiness) = oneshot::channel();
        let version = runtime.version().to_owned();
        let drain = tokio::spawn(async move {
            let _completed = completed;
            if let Some(stdout) = stdout {
                let mut stdout = BufReader::new(stdout);
                let mut line = Vec::new();
                let result = match (&mut stdout)
                    .take(READINESS_BYTES as u64 + 1)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(_) => parse_readiness(&line, password, pid, version),
                    Err(_) => Err(BackendError::Readiness),
                };
                let _ = reply.send(result);
                let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
            }
        });
        Ok(Spawned {
            process: Box::new(DirectChild {
                child,
                pid,
                stdin,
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
        .stdout(Stdio::piped())
        .kill_on_drop(true);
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
    child: Child,
    pid: u32,
    stdin: Option<ChildStdin>,
    successful_exit: Option<bool>,
    drain: Option<JoinHandle<()>>,
    drained: Cancellation,
}

impl OwnedProcess for DirectChild {
    fn id(&self) -> u32 {
        self.pid
    }

    fn is_lost(&mut self) -> bool {
        self.pid == 0 || self.drained.is_cancelled() || !matches!(self.child.try_wait(), Ok(None))
    }

    fn lost(&mut self) -> ClientFuture<'_, ()> {
        Box::pin(async {
            tokio::select! {
                biased;
                _ = self.child.wait() => {},
                _ = self.drained.cancelled() => {},
            }
        })
    }

    fn retire(&mut self) -> ClientFuture<'_, Result<(), BackendError>> {
        Box::pin(async {
            retire_child(self).await?;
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
        if let Ok(Ok(status)) = tokio::time::timeout(GRACE, self.child.wait()).await {
            self.successful_exit = Some(status.success());
            true
        } else {
            false
        }
    }

    fn terminate(&mut self) {
        let _ = self.signal_term();
    }

    fn kill(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl DirectChild {
    #[cfg(unix)]
    fn signal_term(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        let pid = self
            .child
            .id()
            .and_then(|pid| libc::pid_t::try_from(pid).ok())
            .filter(|&pid| pid > 0)
            .ok_or_else(|| io::Error::other("missing owned child"))?;
        let sent = unsafe { libc::kill(pid, libc::SIGTERM) };
        if sent == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(unix))]
    fn signal_term(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TERM unavailable",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_private_command_and_readiness_use_only_the_owned_lease() {
        let runtime = VerifiedRuntime::fixture("0.14.0", "synthetic");
        let command = private_command(&runtime, "synthetic-auth");
        let command = command.as_std();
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

    #[tokio::test]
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
