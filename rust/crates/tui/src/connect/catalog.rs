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
    Ready { models: Vec<Model> },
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
            Self::Unknown => "The local CLI did not return a usable model list.",
        }
    }
}

pub(crate) struct Model {
    pub slug: String,
    pub label: String,
}

impl State {
    pub fn items(&self) -> Vec<Item> {
        let limitation = "Headless execution blocked: account identity and isolation unverified.";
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
            Self::Settled(Result::Ready { models }) => {
                let mut items = vec![item("Back").details(vec![limitation.into()])];
                items.extend(models.iter().map(|model| {
                    let mut row = item(&model.label).details(vec![model.slug.clone()]);
                    row.keywords.clone_from(&model.slug);
                    row
                }));
                return items;
            }
        };
        vec![item("Back").details(vec![message.into(), limitation.into()])]
    }

    pub fn spec<'a>(&self, items: &'a [Item]) -> Spec<'a> {
        let ink = dialog::style(dialog::SUBDUED, dialog::PANEL, false);
        Spec {
            filter: matches!(self, Self::Settled(Result::Ready { .. })),
            footer: vec![("Local CLI configuration".into(), ink)],
            ..spec("Antigravity CLI", items)
        }
    }
}

pub(crate) async fn read() -> Result {
    tokio::time::timeout(Duration::from_secs(15), read_bundled())
        .await
        .ok()
        .flatten()
        .unwrap_or(Result::RuntimeUnavailable)
}

async fn read_bundled() -> Option<Result> {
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
    let mut child = Command::new(runtime)
        .arg("--ycoding-internal-antigravity-models-v1")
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
                    })
                })
                .collect::<Option<_>>()?;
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
}
