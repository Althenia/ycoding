use ycoding_schema::{
    DecodeError, DecodeErrorKind, JsonPath, JsonValue, LosslessString, ObjectDecoder,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub enabled: bool,
    pub disabled_mode: bool,
}

impl Default for Resolved {
    fn default() -> Self {
        Self {
            enabled: true,
            disabled_mode: false,
        }
    }
}

impl Resolved {
    pub fn active(&self) -> bool {
        self.enabled && !self.disabled_mode
    }
}

fn layer(resolved: Resolved, value: &JsonValue, path: &JsonPath) -> Result<Resolved, DecodeError> {
    let object = ObjectDecoder::new(value, path)?;
    let disabled_mode = match object.optional::<LosslessString>("mode")? {
        None => resolved.disabled_mode,
        Some(mode) => match mode.as_str() {
            Some("disabled") => true,
            Some("adaptive" | "parallel" | "sequential") => false,
            _ => {
                return Err(path.key("mode").error(DecodeErrorKind::Expected(
                    "adaptive, parallel, sequential or disabled",
                )));
            }
        },
    };
    Ok(Resolved {
        enabled: object
            .optional::<bool>("enabled")?
            .unwrap_or(resolved.enabled),
        disabled_mode,
    })
}

pub fn resolve<'a>(
    mut values: impl Iterator<Item = &'a JsonValue>,
) -> Result<Option<Resolved>, DecodeError> {
    let path = JsonPath::default().key("harness");
    values.try_fold(None, |resolved: Option<Resolved>, value| {
        layer(resolved.unwrap_or_default(), value, &path).map(Some)
    })
}
