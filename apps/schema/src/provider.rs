use crate::integration::Id as IntegrationId;
use crate::{
    DecodeError, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder,
    ObjectEncoder,
};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Id(pub LosslessString);
pub const RETIRED_DIAGNOSTIC: &str = "Provider no longer supported";

const RETIRED_IDS: &[&str] = &[
    "agy",
    "alibaba",
    "amazon-bedrock",
    "azure",
    "azure-cognitive-services",
    "cerebras",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "cohere",
    "cursor",
    "deepinfra",
    "gateway",
    "github-copilot",
    "gitlab",
    "google-vertex",
    "google-vertex-anthropic",
    "groq",
    "kilo",
    "llmgateway",
    "meta",
    "mistral",
    "muse",
    "nvidia",
    "opencode",
    "opencode-go",
    "perplexity",
    "runpod",
    "sap-ai-core",
    "snowflake-cortex",
    "togetherai",
    "vercel",
    "venice",
    "xai",
    "zai",
    "zai-coding-plan",
    "zenmux",
];

pub fn is_retired(id: &str) -> bool {
    RETIRED_IDS
        .iter()
        .any(|retired| id.eq_ignore_ascii_case(retired))
        || (id != "antigravity" && id.eq_ignore_ascii_case("antigravity"))
}

pub fn is_retired_route(id: &str) -> bool {
    is_retired(id)
}

#[cfg(test)]
mod provider_id_tests {
    #[test]
    fn canonical_antigravity_is_not_retired() {
        assert!(!super::is_retired("antigravity"));
        assert!(super::is_retired("AntiGravity"));
        assert!(super::is_retired("agy"));
        assert!(super::is_retired("MuSe"));
        assert!(!super::is_retired("openai"));
        assert!(!super::is_retired_route("antigravity"));
        assert!(super::is_retired_route("AntiGravity"));
        assert!(super::is_retired_route("agy"));
        assert!(super::is_retired_route("muse"));
        assert!(!super::is_retired_route("openai"));
        for kept in ["openai", "anthropic", "antigravity", "openrouter", "google"] {
            assert!(!super::is_retired(kept), "{kept} must stay supported");
            assert!(!super::is_retired_route(kept), "{kept} must stay supported");
        }
        for removed in [
            "alibaba",
            "amazon-bedrock",
            "azure",
            "azure-cognitive-services",
            "cerebras",
            "cloudflare-ai-gateway",
            "cloudflare-workers-ai",
            "cohere",
            "cursor",
            "deepinfra",
            "gateway",
            "github-copilot",
            "gitlab",
            "google-vertex",
            "google-vertex-anthropic",
            "groq",
            "kilo",
            "llmgateway",
            "meta",
            "mistral",
            "nvidia",
            "opencode",
            "opencode-go",
            "perplexity",
            "runpod",
            "sap-ai-core",
            "snowflake-cortex",
            "togetherai",
            "vercel",
            "venice",
            "xai",
            "zai",
            "zai-coding-plan",
            "zenmux",
        ] {
            assert!(super::is_retired(removed), "{removed} must be retired");
            assert!(
                super::is_retired_route(removed),
                "{removed} route must be retired"
            );
        }
    }
}

impl Id {
    pub fn is_retired(&self) -> bool {
        self.0.as_str().is_some_and(is_retired)
    }

    pub fn is_retired_route(&self) -> bool {
        self.0.as_str().is_some_and(is_retired_route)
    }
}

impl DomainDecode for Id {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        LosslessString::decode_at(value, path).map(Self)
    }
}
impl DomainEncode for Id {
    fn encode(&self) -> JsonValue {
        self.0.encode()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntegrationRef {
    pub provider_id: Id,
    pub integration_id: IntegrationId,
}
impl DomainDecode for IntegrationRef {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            provider_id: o.field("providerID")?,
            integration_id: o.field("integrationID")?,
        })
    }
}
impl DomainEncode for IntegrationRef {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("providerID", &self.provider_id)
            .field("integrationID", &self.integration_id)
            .finish()
    }
}

pub type Package = LosslessString;
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings(pub crate::JsonObject);
impl DomainDecode for Settings {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let object = crate::JsonObject::decode_at(v, p)?;
        for (key, value) in object.iter() {
            crate::domain::Json::decode_at(value, &p.key(key.clone()))?;
        }
        Ok(Self(object))
    }
}
impl DomainEncode for Settings {
    fn encode(&self) -> JsonValue {
        self.0.encode()
    }
}
fn settings(v: &JsonValue, p: &JsonPath) -> Result<Settings, DecodeError> {
    Settings::decode_at(v, p)
}
fn headers(v: &JsonValue, p: &JsonPath) -> Result<crate::JsonObject, DecodeError> {
    let object = crate::JsonObject::decode_at(v, p)?;
    for (key, value) in object.iter() {
        LosslessString::decode_at(value, &p.key(key.clone()))?;
    }
    Ok(object)
}
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub settings: Settings,
    pub headers: crate::JsonObject,
    pub body: Settings,
}
impl DomainDecode for Request {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            settings: settings(&o.field::<JsonValue>("settings")?, &p.key("settings"))?,
            headers: headers(&o.field::<JsonValue>("headers")?, &p.key("headers"))?,
            body: settings(&o.field::<JsonValue>("body")?, &p.key("body"))?,
        })
    }
}
impl DomainEncode for Request {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("settings", &self.settings)
            .field("headers", &self.headers)
            .field("body", &self.body)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overlays {
    pub settings: Option<Settings>,
    pub headers: Option<crate::JsonObject>,
    pub body: Option<Settings>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: Id,
    pub integration_id: Option<IntegrationId>,
    pub name: LosslessString,
    pub disabled: Option<bool>,
    pub package: Package,
    pub overlays: Overlays,
}
impl DomainDecode for Info {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            integration_id: o.optional("integrationID")?,
            name: o.field("name")?,
            disabled: o.optional("disabled")?,
            package: o.field("package")?,
            overlays: Overlays {
                settings: o
                    .optional::<JsonValue>("settings")?
                    .map(|v| settings(&v, &p.key("settings")))
                    .transpose()?,
                headers: o
                    .optional::<JsonValue>("headers")?
                    .map(|v| headers(&v, &p.key("headers")))
                    .transpose()?,
                body: o
                    .optional::<JsonValue>("body")?
                    .map(|v| settings(&v, &p.key("body")))
                    .transpose()?,
            },
        })
    }
}
impl DomainEncode for Info {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .optional("integrationID", &self.integration_id)
            .field("name", &self.name)
            .optional("disabled", &self.disabled)
            .field("package", &self.package)
            .optional("settings", &self.overlays.settings)
            .optional("headers", &self.overlays.headers)
            .optional("body", &self.overlays.body)
            .finish()
    }
}
