use crate::settings::Settings;
use serde_json::{Value, json};
use std::sync::OnceLock;

static RUNNING: OnceLock<String> = OnceLock::new();

pub(crate) const MANAGED: &str = "Managed local backend (shared)";
pub(crate) const PRIVATE: &str = "Dedicated local runtime";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Managed,
    Private,
    Machine(String),
}

impl Choice {
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Managed => MANAGED,
            Self::Private => PRIVATE,
            Self::Machine(url) => url,
        }
    }

    fn stored(&self) -> &str {
        match self {
            Self::Managed => "managed",
            Self::Private => "private",
            Self::Machine(url) => url,
        }
    }
}

pub(crate) fn origin(text: &str) -> Option<String> {
    let url = url::Url::parse(text.trim()).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    plain.then(|| url.origin().ascii_serialization())
}

pub(crate) fn machines(settings: &Settings) -> Vec<String> {
    let value = settings.snapshot();
    let mut machines = Vec::new();
    for entry in value["backend"]["machines"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(url) = entry.as_str().and_then(origin)
            && !machines.contains(&url)
        {
            machines.push(url);
        }
    }
    machines
}

pub(crate) fn saved(settings: &Settings) -> Choice {
    match settings.snapshot()["backend"]["use"].as_str() {
        Some("private") => Choice::Private,
        Some(text) => origin(text).map_or(Choice::Managed, Choice::Machine),
        None => Choice::Managed,
    }
}

pub(crate) fn save(
    settings: &mut Settings,
    choice: &Choice,
    machines: &[String],
) -> Result<(), String> {
    let value: Value = json!({"machines": machines, "use": choice.stored()});
    settings.update(&["backend"], value)
}

pub(crate) fn started(label: String) {
    let _ = RUNNING.set(label);
}

pub(crate) fn running() -> Option<String> {
    RUNNING.get().cloned()
}
