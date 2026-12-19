use super::{Configuration, Entry, Error, Scope, Target, WriteError, load_file};
use ycoding_schema::JsonValue;

pub const DEFAULT_REFRESH_INTERVAL_SECONDS: u32 = 300;
pub const MIN_REFRESH_INTERVAL_SECONDS: u32 = 1;
pub const MAX_REFRESH_INTERVAL_SECONDS: u32 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderUsageRefresh {
    pub refresh_interval_seconds: u32,
    pub configured: bool,
}

impl Default for ProviderUsageRefresh {
    fn default() -> Self {
        Self {
            refresh_interval_seconds: DEFAULT_REFRESH_INTERVAL_SECONDS,
            configured: false,
        }
    }
}

fn section(root: &JsonValue) -> Option<&JsonValue> {
    match root {
        JsonValue::Object(root) => root.get(&"provider_usage".into()),
        _ => None,
    }
}

fn interval_value(root: &JsonValue) -> Option<u32> {
    let JsonValue::Object(usage) = section(root)? else {
        return None;
    };
    match usage.get(&"refresh_interval_seconds".into()) {
        Some(JsonValue::Number(seconds))
            if seconds.fract() == 0.0
                && *seconds >= f64::from(MIN_REFRESH_INTERVAL_SECONDS)
                && *seconds <= f64::from(MAX_REFRESH_INTERVAL_SECONDS) =>
        {
            Some(*seconds as u32)
        }
        _ => None,
    }
}

impl Configuration {
    pub fn provider_usage_refresh(&self) -> Result<ProviderUsageRefresh, Error> {
        let mut entries = Vec::new();
        let mut diagnostics = Vec::new();
        for name in ["ycoding.json", "ycoding.jsonc"] {
            load_file(
                &self.options.roots.config.join(name),
                &self.options,
                &mut entries,
                &mut diagnostics,
            )?;
        }
        if diagnostics.iter().any(|diagnostic| {
            diagnostic.reason.0.as_str() == Some("invalid-json")
                || diagnostic
                    .json_path
                    .as_ref()
                    .and_then(|path| path.as_str())
                    .is_some_and(|path| {
                        path == "$.provider_usage"
                            || path == "$.provider_usage.refresh_interval_seconds"
                    })
        }) {
            return Ok(ProviderUsageRefresh::default());
        }
        Ok(entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Document { info, .. } => interval_value(info),
                _ => None,
            })
            .next_back()
            .map_or_else(ProviderUsageRefresh::default, |refresh_interval_seconds| {
                ProviderUsageRefresh {
                    refresh_interval_seconds,
                    configured: true,
                }
            }))
    }

    pub fn write_provider_usage_refresh_interval(
        &self,
        seconds: u32,
    ) -> Result<Target, WriteError> {
        if !(MIN_REFRESH_INTERVAL_SECONDS..=MAX_REFRESH_INTERVAL_SECONDS).contains(&seconds) {
            return Err(WriteError::InvalidConfig);
        }
        self.write(Scope::Global, false, |text| {
            let current = ycoding_jsonc::parse(text.trim_start_matches('\u{feff}'))
                .map_err(|_| WriteError::InvalidConfig)?;
            if !matches!(current, JsonValue::Object(_)) {
                return Err(WriteError::InvalidConfig);
            }
            if let Some(usage) = section(&current)
                && !matches!(usage, JsonValue::Object(_))
            {
                return Err(WriteError::InvalidConfig);
            }
            ycoding_jsonc::modify(
                text,
                &["provider_usage".into(), "refresh_interval_seconds".into()],
                &JsonValue::Number(f64::from(seconds)),
            )
            .map_err(|_| WriteError::InvalidConfig)
        })
    }
}
