use super::prompt_cache::sha256;
use ycoding_schema::{
    DecodeError, DomainDecode, JsonPath, JsonValue, ObjectDecoder, ObjectEncoder, model,
    schema::NonNegativeInt, stringify_json,
};

const ALGORITHM_REVISION: f64 = 5.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub keep_recent_messages: Option<i64>,
    pub reserved_output_tokens: Option<i64>,
    pub context_safety_margin_tokens: Option<i64>,
    pub timeout_seconds: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub max_manifest_bytes: Option<i64>,
    pub max_internal_passes: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolved {
    pub keep_recent_messages: i64,
    pub reserved_output_tokens: i64,
    pub context_safety_margin_tokens: i64,
    pub timeout_seconds: i64,
    pub max_output_tokens: i64,
    pub max_manifest_bytes: i64,
    pub max_internal_passes: i64,
    /// How long provider help may take where no budget is configured. Not a setting.
    pub unbudgeted_seconds: u64,
}

impl Resolved {
    /// When provider help for a job that starts now ends, whatever the provider does.
    pub fn helper_deadline(&self, now: std::time::Instant) -> std::time::Instant {
        let unbudgeted = now + std::time::Duration::from_secs(self.unbudgeted_seconds);
        u64::try_from(self.timeout_seconds)
            .ok()
            .filter(|seconds| *seconds > 0)
            .and_then(|seconds| now.checked_add(std::time::Duration::from_secs(seconds)))
            .unwrap_or(unbudgeted)
    }

    pub fn output_reserve_tokens(&self, requested: Option<f64>) -> i64 {
        self.reserved_output_tokens
            .max(requested.map_or(0, |tokens| tokens as i64))
            .max(0)
    }
}

impl Default for Resolved {
    fn default() -> Self {
        Self {
            keep_recent_messages: 20,
            reserved_output_tokens: 0,
            context_safety_margin_tokens: 4_096,
            timeout_seconds: 60,
            max_output_tokens: 0,
            max_manifest_bytes: 65_536,
            max_internal_passes: 8,
            unbudgeted_seconds: 600,
        }
    }
}

pub fn resolve(infos: &[Info]) -> Resolved {
    infos
        .iter()
        .fold(Resolved::default(), |result, info| Resolved {
            keep_recent_messages: info
                .keep_recent_messages
                .unwrap_or(result.keep_recent_messages),
            reserved_output_tokens: info
                .reserved_output_tokens
                .unwrap_or(result.reserved_output_tokens),
            context_safety_margin_tokens: info
                .context_safety_margin_tokens
                .unwrap_or(result.context_safety_margin_tokens),
            timeout_seconds: info.timeout_seconds.unwrap_or(result.timeout_seconds),
            max_output_tokens: info.max_output_tokens.unwrap_or(result.max_output_tokens),
            max_manifest_bytes: info.max_manifest_bytes.unwrap_or(result.max_manifest_bytes),
            max_internal_passes: info
                .max_internal_passes
                .unwrap_or(result.max_internal_passes),
            unbudgeted_seconds: result.unbudgeted_seconds,
        })
}

pub fn admission_digest(policy: &Resolved) -> String {
    sha256(&stringify_json(
        &ObjectEncoder::new()
            .field("revision", &ALGORITHM_REVISION)
            .field(
                "policy",
                &ObjectEncoder::new()
                    .field("keepRecentMessages", &(policy.keep_recent_messages as f64))
                    .field(
                        "reservedOutputTokens",
                        &(policy.reserved_output_tokens as f64),
                    )
                    .field(
                        "contextSafetyMarginTokens",
                        &(policy.context_safety_margin_tokens as f64),
                    )
                    .field("timeoutSeconds", &(policy.timeout_seconds as f64))
                    .field("maxOutputTokens", &(policy.max_output_tokens as f64))
                    .field("maxManifestBytes", &(policy.max_manifest_bytes as f64))
                    .field("maxInternalPasses", &(policy.max_internal_passes as f64))
                    .finish(),
            )
            .finish(),
    ))
}

pub fn job_digest(policy: &Resolved, selection: &model::Ref, route: &str) -> String {
    sha256(&stringify_json(
        &ObjectEncoder::new()
            .field("policy", admission_digest(policy).as_str())
            .field("providerID", &selection.provider_id)
            .field("modelID", &selection.id)
            .optional("variant", &selection.variant)
            .optional("profile", &selection.profile)
            .field("route", route)
            .finish(),
    ))
}

impl DomainDecode for Info {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        let count = |name: &str| -> Result<Option<i64>, DecodeError> {
            Ok(object
                .optional::<NonNegativeInt>(name)?
                .map(|count| count.get()))
        };
        Ok(Self {
            keep_recent_messages: count("keep_recent_messages")?,
            reserved_output_tokens: count("reserved_output_tokens")?,
            context_safety_margin_tokens: count("context_safety_margin_tokens")?,
            timeout_seconds: count("timeout_seconds")?,
            max_output_tokens: count("max_output_tokens")?,
            max_manifest_bytes: count("max_manifest_bytes")?,
            max_internal_passes: count("max_internal_passes")?,
        })
    }
}
