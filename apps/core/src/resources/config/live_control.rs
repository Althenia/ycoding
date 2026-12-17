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
        let mut entries = Vec::new();
        let mut diagnostics = Vec::new();
        for name in ["ycoding.json", "ycoding.jsonc"] {
            if load_file(
                &self.options.roots.config.join(name),
                &self.options,
                &mut entries,
                &mut diagnostics,
            )
            .is_err()
            {
                return Settings::default();
            }
        }
        Settings::decode(
            entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Document { info, .. } => section(info),
                    _ => None,
                })
                .next_back(),
        )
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
