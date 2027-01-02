use super::{
    catalog::{Catalog, credential_matches_model, merge_headers, merge_settings},
    credential,
};
use std::fmt;
use ycoding_schema::{DomainEncode, LosslessString, model, provider};

mod language;
pub use language::from_language;
mod providers;
pub mod quota;
pub(crate) mod standalone;
pub use providers::ProviderContext;
mod route;
pub use route::{
    ClaudeHost, from_catalog_model, from_catalog_model_with_claude,
    from_catalog_model_with_claude_context,
};
pub(crate) const BUILTIN_PROVIDER_IDS: [&str; 6] = [
    "openai",
    "anthropic",
    "antigravity",
    "openrouter",
    "google",
    "grok",
];
pub fn account_identity(credential: &credential::Info) -> LosslessString {
    let material = super::catalog::object(&[
        ("integrationID", credential.integration_id().encode()),
        ("credentialID", credential.id().encode()),
        (
            "accountGeneration",
            (credential.account_generation() as f64).encode(),
        ),
    ]);
    ring::digest::digest(
        &ring::digest::SHA256,
        ycoding_schema::stringify_json(&material).as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect::<String>()
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ProviderRetired,
    ModelUnavailable,
    VariantUnavailable,
    ProfileUnavailable,
    ClaudeCliUnavailable,
    UnsupportedPackage,
    InvalidSettings,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ProviderRetired => provider::RETIRED_DIAGNOSTIC,
            Self::ModelUnavailable => "Model unavailable",
            Self::VariantUnavailable => "Variant unavailable",
            Self::ProfileUnavailable => "Selected profile is unavailable; select the profile again",
            Self::ClaudeCliUnavailable => super::auth::claude::CLI_REQUIRED,
            Self::UnsupportedPackage => "Unsupported provider package",
            Self::InvalidSettings => "Invalid provider settings",
        })
    }
}
impl std::error::Error for Error {}

fn check_grok_access(
    info: &model::Info,
    value: Option<&ycoding_schema::credential::Value>,
) -> Result<(), Error> {
    use super::auth::grok;
    let provider = info.provider_id.0.as_str() == Some(grok::INTEGRATION);
    let package =
        info.package.as_ref().and_then(|id| id.as_str()) == Some(ycoding_ai::grok::PACKAGE);
    if provider != package {
        return Err(Error::UnsupportedPackage);
    }
    if provider {
        if !grok::valid_grant(value) {
            return Err(Error::ProfileUnavailable);
        }
        if !info
            .model_id
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err(Error::ModelUnavailable);
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq)]
pub struct Resolved {
    pub info: model::Info,
    pub selection: model::Ref,
    pub supports_temperature: bool,
}
impl fmt::Debug for Resolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ResolvedModel([redacted])")
    }
}
pub struct Resolver {
    catalog: std::sync::RwLock<std::sync::Arc<Catalog>>,
}
impl Resolver {
    pub fn new(catalog: Catalog) -> Self {
        Self {
            catalog: std::sync::RwLock::new(std::sync::Arc::new(catalog)),
        }
    }
    pub fn catalog(&self) -> std::sync::Arc<Catalog> {
        self.catalog
            .read()
            .expect("Catalog writers only replace owned snapshots")
            .clone()
    }
    pub fn replace(&self, catalog: Catalog) -> Result<(), Error> {
        let catalog = std::sync::Arc::new(catalog);
        *self.catalog.write().map_err(|_| Error::ModelUnavailable)? = catalog;
        Ok(())
    }
    pub fn resolve(
        &self,
        selection: &model::Ref,
        saved: &[credential::Info],
        connection: Option<&credential::Info>,
    ) -> Result<Resolved, Error> {
        resolve_catalog(&self.catalog(), selection, saved, connection)
    }
}
pub(crate) fn resolve_catalog(
    catalog: &Catalog,
    selection: &model::Ref,
    saved: &[credential::Info],
    connection: Option<&credential::Info>,
) -> Result<Resolved, Error> {
    if selection.provider_id.is_retired() {
        return Err(Error::ProviderRetired);
    }
    let provider = catalog
        .provider(&selection.provider_id)
        .ok_or(Error::ModelUnavailable)?;
    if !catalog.provider_permitted(&selection.provider_id) {
        return Err(Error::ModelUnavailable);
    }
    if !catalog.provider_runnable(&selection.provider_id) {
        return Err(Error::UnsupportedPackage);
    }
    if !catalog.provider_available(provider, saved) {
        return Err(Error::ModelUnavailable);
    }
    let model = catalog
        .get(
            &selection.provider_id,
            &selection.id,
            selection.profile.as_ref(),
            saved,
        )
        .ok_or(if selection.profile.is_some() {
            Error::ProfileUnavailable
        } else {
            Error::ModelUnavailable
        })?;
    if !catalog.model_runnable(&model) {
        return Err(Error::UnsupportedPackage);
    }
    if connection.is_some_and(|credential| !credential_matches_model(&model, credential)) {
        return Err(Error::ProfileUnavailable);
    }
    let info = catalog
        .for_connection(&model, connection)
        .ok_or(Error::ModelUnavailable)?;
    Ok(Resolved {
        info: with_variant(info, selection.variant.as_ref())?,
        selection: selection.clone(),
        supports_temperature: catalog.supports_temperature(&selection.provider_id, &selection.id),
    })
}
pub fn with_variant(
    mut info: model::Info,
    variant: Option<&model::VariantId>,
) -> Result<model::Info, Error> {
    let Some(id) = variant else {
        return Ok(info);
    };
    let variant = info
        .variants
        .iter()
        .find(|v| &v.id == id)
        .ok_or(Error::VariantUnavailable)?;
    info.settings = merge_settings(info.settings.as_ref(), variant.settings.as_ref());
    info.body = merge_settings(info.body.as_ref(), variant.body.as_ref());
    info.headers = match (&info.headers, &variant.headers) {
        (Some(a), Some(b)) => Some(merge_headers(a, b)),
        (None, Some(b)) => Some(b.clone()),
        _ => info.headers,
    };
    Ok(info)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderFamily {
    OpenAI,
    Anthropic,
    Google,
    Grok,
    OpenRouter,
    Compatible,
}
pub fn family(package: &provider::Package) -> Result<ProviderFamily, Error> {
    let package = package.as_str().ok_or(Error::UnsupportedPackage)?;
    let package = package.strip_prefix("aisdk:").unwrap_or(package);
    match package {
        "@ai-sdk/openai"
        | "@ycoding-ai/ai/providers/openai"
        | "@ycoding-ai/ai/providers/openai/responses" => Ok(ProviderFamily::OpenAI),
        "@ai-sdk/anthropic"
        | "@ycoding-ai/ai/providers/anthropic"
        | "@ycoding-ai/ai/providers/anthropic-compatible" => Ok(ProviderFamily::Anthropic),
        "@ai-sdk/google" | "@ycoding-ai/ai/providers/google" => Ok(ProviderFamily::Google),
        ycoding_ai::grok::PACKAGE => Ok(ProviderFamily::Grok),
        "@ai-sdk/openai-compatible"
        | "@ycoding-ai/ai/providers/openai-compatible"
        | "@ycoding-ai/ai/providers/openai-compatible/responses" => Ok(ProviderFamily::Compatible),
        "@openrouter/ai-sdk-provider" | "@ycoding-ai/ai/providers/openrouter" => {
            Ok(ProviderFamily::OpenRouter)
        }
        _ => Err(Error::UnsupportedPackage),
    }
}
