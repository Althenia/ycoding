use serde_json::Value;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

const SHELL_INSTALL: bool = cfg!(any(target_os = "macos", target_os = "linux"));
const INSTALL: &str = if SHELL_INSTALL {
    "curl -fsSL https://antigravity.google/cli/install.sh | bash"
} else {
    "https://antigravity.google/docs/cli/getting-started"
};
pub(super) const LOGIN: &str = "agy acp --login";

const MAX_REPLY: u64 = 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) enum State {
    Loading(Arc<()>),
    Settled(Result),
}

pub(crate) enum Result {
    Ready {
        models: Vec<Model>,
    },
    Observed {
        models: Vec<Model>,
        selection: Value,
        capacity: u64,
    },
    Empty,
    Missing,
    Unavailable(Failure),
    RuntimeUnavailable,
}

pub(crate) enum Failure {
    HomeDirectory,
    Timeout,
    OutputLimit,
    InvalidListing,
    ProcessError,
    CliDiagnostics,
    AuthenticationRequired,
    SubscriptionRequired,
    Unknown,
}

impl Failure {
    fn message(&self) -> &'static str {
        match self {
            Self::HomeDirectory => "The terminal home directory is unavailable.",
            Self::Timeout => "The local CLI timed out while listing models.",
            Self::OutputLimit => "The local CLI returned too much output.",
            Self::InvalidListing => "The local CLI returned an unrecognized model list.",
            Self::ProcessError => "YCoding could not start or read the local CLI.",
            Self::CliDiagnostics => "agy models exited unsuccessfully or reported diagnostics.",
            Self::AuthenticationRequired => "Sign in with agy in a terminal, then retry here.",
            Self::SubscriptionRequired => {
                "Antigravity requires an active subscription. Check your subscription in agy, then retry."
            }
            Self::Unknown => "The local CLI did not return a usable model list.",
        }
    }
}

pub(crate) struct Model {
    pub slug: String,
    pub label: String,
    pub id: String,
    pub name: String,
    pub variant: Option<String>,
}

impl State {
    pub fn copy_text(&self) -> Option<&'static str> {
        match self {
            Self::Settled(Result::Missing) => Some(INSTALL),
            Self::Settled(Result::Unavailable(Failure::AuthenticationRequired)) => Some(LOGIN),
            _ => None,
        }
    }

    pub fn panel(&self, size: (usize, usize)) -> crate::dialog::Panel {
        let retry = &[("r", "retry")][..];
        let (message, actions): (&str, &[(&str, &str)]) = match self {
            Self::Loading(_) => ("Loading local models…", &[]),
            Self::Settled(Result::Missing) if SHELL_INSTALL => (
                "agy was not found. Run the install command in your terminal, then retry.",
                &[("c", "copy install command"), ("r", "retry")],
            ),
            Self::Settled(Result::Missing) => (
                "agy was not found. Follow the installation guide, then make sure agy is on PATH.",
                &[("c", "copy installation guide"), ("r", "retry")],
            ),
            Self::Settled(Result::Unavailable(Failure::AuthenticationRequired)) => (
                "Sign in with agy in this terminal. YCoding checks the connection when sign-in finishes.",
                &[("enter", "sign in"), ("c", "copy command"), ("r", "retry")],
            ),
            Self::Settled(Result::Unavailable(reason)) => (reason.message(), retry),
            Self::Settled(Result::Empty | Result::Ready { .. } | Result::Observed { .. }) => (
                "No models reported by agy. Check the account and retry.",
                retry,
            ),
            Self::Settled(Result::RuntimeUnavailable) => (
                "The bundled runtime could not start or answer. Check the local YCoding installation.",
                retry,
            ),
        };
        crate::authorize::account_panel(
            "Antigravity account",
            self.copy_text(),
            None,
            message,
            actions,
            size,
        )
    }
}

pub(crate) async fn read() -> Result {
    read_selected(None).await
}

pub(crate) async fn read_selected(selection: Option<&Value>) -> Result {
    let Some(child) = spawn_bundled(selection) else {
        return Result::RuntimeUnavailable;
    };
    read_child(child, READ_TIMEOUT).await
}

pub(super) fn bundled() -> Option<std::process::Command> {
    let frontend = std::env::current_exe().ok()?.canonicalize().ok()?;
    let runtime = frontend.with_file_name(if cfg!(windows) {
        "ycoding-runtime.exe"
    } else {
        "ycoding-runtime"
    });
    if !std::fs::symlink_metadata(&runtime)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let mut command = std::process::Command::new(runtime);
    command
        .env_remove("YCODING_PASSWORD")
        .env_remove("YCODING_SERVER_PASSWORD");
    Some(command)
}

fn spawn_bundled(selection: Option<&Value>) -> Option<Child> {
    let mut command = Command::from(bundled()?);
    command.arg("--ycoding-internal-antigravity-models-v1");
    if let Some(selection) = selection {
        command.arg(selection.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()
}

async fn read_child(child: Child, limit: Duration) -> Result {
    match tokio::time::timeout(limit, collect_reply(child)).await {
        Ok(Some(result)) => result,
        Ok(None) => Result::RuntimeUnavailable,
        Err(_) => Result::Unavailable(Failure::Timeout),
    }
}

async fn collect_reply(mut child: Child) -> Option<Result> {
    let mut stdout = child.stdout.take()?.take(MAX_REPLY + 1);
    let mut bytes = Vec::new();
    stdout.read_to_end(&mut bytes).await.ok()?;
    if bytes.len() as u64 > MAX_REPLY || !child.wait().await.ok()?.success() {
        return None;
    }
    decode(serde_json::from_slice(&bytes).ok()?)
}

pub(crate) fn decode(value: Value) -> Option<Result> {
    match value["status"].as_str()? {
        "ready" => {
            let models = value["models"].as_array()?;
            if models.is_empty() {
                return Some(Result::Empty);
            }
            let models = models
                .iter()
                .map(|model| {
                    Some(Model {
                        slug: model["slug"].as_str()?.to_owned(),
                        label: model["label"].as_str()?.to_owned(),
                        id: model["id"].as_str()?.to_owned(),
                        name: model["name"].as_str()?.to_owned(),
                        variant: model["variant"].as_str().map(str::to_owned),
                    })
                })
                .collect::<Option<_>>()?;
            if let (Some(selection), Some(capacity)) = (
                value["observation"]["selection"].as_object(),
                value["observation"]["capacity"]
                    .as_u64()
                    .filter(|capacity| *capacity > 0),
            ) {
                return Some(Result::Observed {
                    models,
                    selection: Value::Object(selection.clone()),
                    capacity,
                });
            }
            Some(Result::Ready { models })
        }
        "missing" => Some(Result::Missing),
        "unavailable" => Some(Result::Unavailable(match value["reason"].as_str() {
            Some("home_directory") => Failure::HomeDirectory,
            Some("timeout") => Failure::Timeout,
            Some("output_limit") => Failure::OutputLimit,
            Some("invalid_listing") => Failure::InvalidListing,
            Some("process_error") => Failure::ProcessError,
            Some("cli_failure") => Failure::CliDiagnostics,
            Some("authentication_required") => Failure::AuthenticationRequired,
            Some("subscription_required") => Failure::SubscriptionRequired,
            _ => Failure::Unknown,
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_catalog_requires_a_valid_model_list_but_allows_empty() {
        assert!(matches!(
            decode(json!({"status": "ready", "models": []})),
            Some(Result::Empty)
        ));
        assert!(decode(json!({"status": "ready"})).is_none());
        assert!(decode(json!({"status": "ready", "models": [{"label": "No slug"}]})).is_none());
    }

    #[test]
    fn subscription_required_is_actionable_and_not_linked() {
        let result =
            decode(json!({"status":"unavailable","reason":"subscription_required"})).unwrap();
        let panel = State::Settled(result).panel((120, 30));
        assert!(
            panel
                .lines
                .iter()
                .any(|line| line.text.contains("requires an active subscription"))
        );
        assert!(!panel.lines.iter().any(|line| line.text.contains(LOGIN)));
    }

    #[test]
    fn catalog_read_timeout_covers_backend_discovery_budget() {
        assert!(READ_TIMEOUT >= Duration::from_secs(45));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawned_runtime_timeout_reports_timeout_not_runtime_unavailable() {
        let slow = Command::new("sh")
            .arg("-c")
            .arg("exec sleep 5")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(matches!(
            read_child(slow, Duration::from_millis(50)).await,
            Result::Unavailable(Failure::Timeout)
        ));

        let failing = Command::new("sh")
            .arg("-c")
            .arg("exit 1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(matches!(
            read_child(failing, Duration::from_secs(2)).await,
            Result::RuntimeUnavailable
        ));
    }
}
