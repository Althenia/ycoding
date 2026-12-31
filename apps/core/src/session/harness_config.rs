use super::refinement::{Limits, Mode, Stop};
use crate::resources::config::{Configuration, Entry};
use ycoding_schema::{
    DecodeError, DecodeErrorKind, JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub enabled: bool,
    pub disabled_mode: bool,
}

impl Resolved {
    pub fn active(&self) -> bool {
        self.enabled && !self.disabled_mode
    }
}

fn layer(resolved: Resolved, value: &JsonValue, path: &JsonPath) -> Result<Resolved, DecodeError> {
    let object = ObjectDecoder::new(value, path)?;
    let disabled_mode =
        mode(&object, path)?.map_or(resolved.disabled_mode, |mode| mode == Mode::Disabled);
    Ok(Resolved {
        enabled: object
            .optional::<bool>("enabled")?
            .unwrap_or(resolved.enabled),
        disabled_mode,
    })
}

fn mode(object: &ObjectDecoder<'_>, path: &JsonPath) -> Result<Option<Mode>, DecodeError> {
    object
        .optional::<LosslessString>("mode")?
        .map(|mode| match mode.as_str() {
            Some("disabled") => Ok(Mode::Disabled),
            Some("adaptive") => Ok(Mode::Adaptive),
            Some("parallel") => Ok(Mode::Parallel),
            Some("sequential") => Ok(Mode::Sequential),
            _ => Err(path.key("mode").error(DecodeErrorKind::Expected(
                "adaptive, parallel, sequential or disabled",
            ))),
        })
        .transpose()
}

pub fn resolve<'a>(
    mut values: impl Iterator<Item = &'a JsonValue>,
) -> Result<Option<Resolved>, DecodeError> {
    let path = JsonPath::default().key("harness");
    values.try_fold(None, |resolved: Option<Resolved>, value| {
        layer(resolved.unwrap_or_default(), value, &path).map(Some)
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trial {
    pub limits: Limits,
    pub review_only: Vec<&'static str>,
}

impl Trial {
    pub fn limits_value(&self) -> JsonValue {
        let json = serde_json::to_string(&self.limits).expect("bounded numeric limits");
        ycoding_schema::parse_json(&json).expect("serialized limits")
    }
}

pub fn trial_documents(configuration: &Configuration) -> impl Iterator<Item = (&JsonObject, bool)> {
    let directory = &configuration.roots().config;
    let end = configuration
        .entries
        .iter()
        .position(|entry| matches!(entry, Entry::Directory(path) if path == directory))
        .unwrap_or_default();
    configuration
        .entries
        .iter()
        .enumerate()
        .filter_map(move |(index, entry)| {
            let Entry::Document {
                path,
                info: JsonValue::Object(fields),
            } = entry
            else {
                return None;
            };
            let trusted = index < end && path.as_ref().is_some_and(|path| global(directory, path));
            Some((fields, trusted))
        })
}

fn global(directory: &std::path::Path, path: &std::path::Path) -> bool {
    if !directory.is_absolute()
        || path.parent() != Some(directory)
        || !matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("ycoding.json" | "ycoding.jsonc")
        )
    {
        return false;
    }
    let (Ok(parent), Ok(file)) = (directory.symlink_metadata(), path.symlink_metadata()) else {
        return false;
    };
    if !parent.is_dir() || !file.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = unsafe { libc::geteuid() };
        if file.nlink() != 1
            || [parent, file]
                .iter()
                .any(|m| m.uid() != uid || m.mode() & 0o022 != 0)
        {
            return false;
        }
    }
    true
}

pub fn trial(configuration: &Configuration) -> Result<Trial, Stop> {
    if configuration.left_out()
        || configuration.diagnostics.iter().any(|item| {
            item.json_path
                .as_ref()
                .and_then(|path| path.as_str())
                .is_some_and(|path| {
                    matches!(path, "$" | "$.harness")
                        || path.starts_with("$.harness.")
                        || path.starts_with("$.harness[")
                })
        })
    {
        return Err(Stop::InvalidLimits);
    }
    let mut enabled = true;
    let mut opted_in = false;
    let mut limits = Limits {
        mode: Mode::Sequential,
        ..Limits::default()
    };
    let mut review_only = Vec::new();
    let path = JsonPath::default().key("harness");
    for (fields, trusted) in trial_documents(configuration) {
        let Some(section) = fields.get(&"harness".into()) else {
            continue;
        };
        let object = ObjectDecoder::new(section, &path).map_err(|_| Stop::InvalidLimits)?;
        let flag = |name| {
            object
                .optional::<bool>(name)
                .map_err(|_| Stop::InvalidLimits)
        };
        if let Some(next) = flag("enabled")? {
            enabled = next && (trusted || enabled);
        }
        if let Some(next) = flag("trials")? {
            opted_in = next && (trusted || opted_in);
        }
        if let Some(next) = mode(&object, &path).map_err(|_| Stop::InvalidLimits)? {
            if trusted || next == Mode::Disabled {
                limits.mode = next;
            } else if enabled && opted_in && limits.mode != Mode::Disabled && next != limits.mode {
                return Err(Stop::InvalidLimits);
            }
        }
        let JsonValue::Object(fields) = section else {
            return Err(Stop::InvalidLimits);
        };
        let apply = |fields: &JsonObject, name: &str, current: u64| -> Result<u64, Stop> {
            let Some(value) = fields.get(&name.into()) else {
                return Ok(current);
            };
            let JsonValue::Number(value) = value else {
                return Err(Stop::InvalidLimits);
            };
            let next = *value as u64;
            Ok(if trusted {
                next
            } else if name == "min_signals" {
                current.max(next)
            } else {
                current.min(next)
            })
        };
        let count = |fields: &JsonObject, name: &str, current: u32| {
            u32::try_from(apply(fields, name, u64::from(current))?).map_err(|_| Stop::InvalidLimits)
        };
        limits.steps = count(fields, "steps", limits.steps)?;
        limits.max_attempts = count(fields, "max_attempts", limits.max_attempts)?;
        limits.max_concurrency = count(fields, "max_concurrency", limits.max_concurrency)?;
        limits.max_depth = count(fields, "max_depth", limits.max_depth)?;
        limits.min_signals = count(fields, "min_signals", limits.min_signals)?;
        limits.recall_limit = count(fields, "recall_limit", limits.recall_limit)?;
        limits.max_tokens = apply(fields, "max_tokens", limits.max_tokens)?;
        limits.max_latency_ms = apply(fields, "max_latency_ms", limits.max_latency_ms)?;
        limits.max_cost_microusd = apply(fields, "max_cost_microusd", limits.max_cost_microusd)?;
        if let Some(JsonValue::Object(ceiling)) = fields.get(&"ceiling".into()) {
            limits.max_items = count(ceiling, "max_items", limits.max_items)?;
            limits.max_item_bytes = count(ceiling, "max_item_bytes", limits.max_item_bytes)?;
            for key in ["agents", "skills", "scripts", "plugins"] {
                if ceiling.get(&key.into()).is_some() && !review_only.contains(&key) {
                    review_only.push(key);
                }
            }
        }
    }
    if !enabled || !opted_in || limits.mode == Mode::Disabled {
        return Err(Stop::Disabled);
    }
    Ok(Trial {
        limits,
        review_only,
    })
}
