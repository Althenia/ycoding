use super::{Configuration, Entry, Scope, WriteError, load_file};
use crate::resources::agent::DEFAULT_ID;
use std::cell::Cell;
use ycoding_schema::JsonValue;

const DEFAULT_AGENT: &[&str] = &["default_agent"];
const SKILLS: &[&str] = &["capabilities", "skills", "enabled"];
const MEMORY: &[&str] = &["memory", "enabled"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentSettings {
    pub default_agent: String,
    pub skills: bool,
    pub memory: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentSettingsChange {
    pub default_agent: Option<String>,
    pub skills: Option<bool>,
    pub memory: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentSettingsRefusal {
    Empty,
    Overridden,
}

fn at<'a>(root: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    path.iter().try_fold(root, |value, key| match value {
        JsonValue::Object(object) => object.get(&(*key).into()),
        _ => None,
    })
}

impl Configuration {
    pub fn agent_settings(&self) -> Result<AgentSettings, WriteError> {
        let documents = self.global_documents()?;
        let value = |path: &[&str]| documents.iter().rev().find_map(|(_, root)| at(root, path));
        Ok(AgentSettings {
            default_agent: match value(DEFAULT_AGENT) {
                Some(JsonValue::String(id)) => id.as_str().unwrap_or(DEFAULT_ID).to_owned(),
                _ => DEFAULT_ID.to_owned(),
            },
            skills: value(SKILLS) != Some(&JsonValue::Bool(false)),
            memory: value(MEMORY) != Some(&JsonValue::Bool(false)),
        })
    }

    pub fn write_agent_settings(
        &self,
        change: AgentSettingsChange,
    ) -> Result<Result<AgentSettings, AgentSettingsRefusal>, WriteError> {
        let edits = [
            (
                DEFAULT_AGENT,
                change.default_agent.map(|id| JsonValue::String(id.into())),
            ),
            (SKILLS, change.skills.map(JsonValue::Bool)),
            (MEMORY, change.memory.map(JsonValue::Bool)),
        ]
        .into_iter()
        .filter_map(|(path, value)| Some((path, value?)))
        .collect::<Vec<_>>();
        if edits.is_empty() {
            return Ok(Err(AgentSettingsRefusal::Empty));
        }
        let overridden = Cell::new(false);
        let written = self.write(Scope::Global, false, |text| {
            let shadowed = self.options.roots.config.join("ycoding.json").exists()
                && self.global_documents()?.iter().any(|(name, root)| {
                    *name == "ycoding.jsonc"
                        && edits.iter().any(|(path, _)| at(root, path).is_some())
                });
            if shadowed {
                overridden.set(true);
                return Err(WriteError::InvalidConfig);
            }
            let current = ycoding_jsonc::parse(text.trim_start_matches('\u{feff}'))
                .map_err(|_| WriteError::InvalidConfig)?;
            if !matches!(current, JsonValue::Object(_)) {
                return Err(WriteError::InvalidConfig);
            }
            edits
                .iter()
                .try_fold(text.to_owned(), |text, (path, value)| {
                    let path = path.iter().map(|key| (*key).to_owned()).collect::<Vec<_>>();
                    ycoding_jsonc::modify(&text, &path, value)
                        .map_err(|_| WriteError::InvalidConfig)
                })
        });
        if overridden.get() {
            return Ok(Err(AgentSettingsRefusal::Overridden));
        }
        written?;
        self.agent_settings().map(Ok)
    }

    fn global_documents(&self) -> Result<Vec<(&'static str, JsonValue)>, WriteError> {
        let mut documents = Vec::new();
        for name in ["ycoding.json", "ycoding.jsonc"] {
            let path = self.options.roots.config.join(name);
            let mut entries = Vec::new();
            load_file(&path, &self.options, &mut entries, &mut Vec::new())
                .map_err(|_| WriteError::InvalidConfig)?;
            match entries.pop() {
                Some(Entry::Document { info, .. }) => documents.push((name, info)),
                _ if std::fs::metadata(&path).is_ok_and(|file| file.len() > 0) => {
                    return Err(WriteError::InvalidConfig);
                }
                _ => {}
            }
        }
        Ok(documents)
    }
}
