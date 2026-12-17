use super::{Configuration, Entry, Scope, Target, WriteError, load_file};
use crate::platform::interaction::planner::Settings;
use ycoding_schema::JsonValue;

fn section(root: &JsonValue) -> Option<&JsonValue> {
    match root {
        JsonValue::Object(root) => root.get(&"live_control".into()),
        _ => None,
    }
}

impl Configuration {
    pub fn live_control(&self) -> Settings {
        self.load_live_control(false).unwrap_or_default()
    }

    pub fn live_control_checked(&self) -> Option<Settings> {
        self.load_live_control(true)
    }

    fn load_live_control(&self, strict: bool) -> Option<Settings> {
        let mut entries = Vec::new();
        let mut diagnostics = Vec::new();
        for name in ["ycoding.json", "ycoding.jsonc"] {
            let path = self.options.roots.config.join(name);
            if strict && path.exists() && std::fs::File::open(&path).is_err() {
                return None;
            }
            load_file(&path, &self.options, &mut entries, &mut diagnostics).ok()?;
        }
        if strict
            && diagnostics.iter().any(|diagnostic| {
                diagnostic.reason.0.as_str() == Some("invalid-json")
                    || diagnostic
                        .json_path
                        .as_ref()
                        .and_then(|path| path.as_str())
                        .is_some_and(|path| path.starts_with("$.live_control"))
            })
        {
            return None;
        }
        Some(Settings::decode(
            entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Document { info, .. } => section(info),
                    _ => None,
                })
                .next_back(),
        ))
    }

    pub fn write_live_control(&self, settings: &Settings) -> Result<Target, WriteError> {
        self.write_live_control_section(&settings.encode())
    }

    pub fn reset_live_control(&self) -> Result<Target, WriteError> {
        self.write_live_control_section(&JsonValue::Object(Default::default()))
    }

    fn write_live_control_section(&self, value: &JsonValue) -> Result<Target, WriteError> {
        self.write(Scope::Global, false, |text| {
            ycoding_jsonc::modify(text, &["live_control".into()], value)
                .map_err(|_| WriteError::InvalidConfig)
        })
    }
}
