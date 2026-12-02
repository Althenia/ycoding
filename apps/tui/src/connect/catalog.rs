use super::spec;
use crate::{
    dialog,
    listing::{Item, Spec, item},
};
use serde_json::Value;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_REPLY: u64 = 1024 * 1024;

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
    pub fn items(&self) -> Vec<Item> {
        let message = match self {
            Self::Loading(_) => "Loading local models…",
            Self::Settled(Result::Missing) => "agy was not found on an absolute PATH entry.",
            Self::Settled(Result::Unavailable(reason)) => reason.message(),
            Self::Settled(Result::Empty) => {
                "No models reported by agy. Check the account and retry."
            }
            Self::Settled(Result::RuntimeUnavailable) => {
                "The bundled runtime could not start or answer. Check the local YCoding installation."
            }
            Self::Settled(Result::Ready { .. } | Result::Observed { .. }) => {
                "Connected · agy. Models are in Select model."
            }
        };
        vec![item("Back").details(vec![message.into()])]
    }

    pub fn spec<'a>(&self, items: &'a [Item]) -> Spec<'a> {
        let ink = dialog::style(dialog::SUBDUED, dialog::PANEL, false);
        Spec {
            filter: false,
            footer: vec![("Local CLI configuration".into(), ink)],
            ..spec("Antigravity CLI", items)
        }
    }
}

pub(crate) async fn read() -> Result {
    read_selected(None).await
}

pub(crate) async fn read_selected(selection: Option<&Value>) -> Result {
    tokio::time::timeout(Duration::from_secs(25), read_bundled(selection))
        .await
        .ok()
        .flatten()
        .unwrap_or(Result::RuntimeUnavailable)
}

async fn read_bundled(selection: Option<&Value>) -> Option<Result> {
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
    let mut command = Command::new(runtime);
    command.arg("--ycoding-internal-antigravity-models-v1");
    if let Some(selection) = selection {
        command.arg(selection.to_string());
    }
    let mut child = command
        .env_remove("YCODING_PASSWORD")
        .env_remove("YCODING_SERVER_PASSWORD")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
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
        let items = State::Settled(result).items();
        assert_eq!(
            items[0].details,
            [
                "Antigravity requires an active subscription. Check your subscription in agy, then retry."
            ]
        );
    }
}
