use super::{Error, ProviderFamily, family, route};
use crate::resources::{
    auth,
    catalog::{field, models_dev::text, object},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_ai::llm::Model;
use ycoding_schema::{DomainDecode, DomainEncode, JsonValue, credential, model};

#[derive(Clone)]
pub struct ProviderContext {
    pub environment: BTreeMap<String, String>,
    pub version: String,
    pub http: crate::exec::HttpClient,
    pub endpoints: BTreeMap<String, String>,
    workspace: Option<PathBuf>,
    pub(super) plugins: Arc<std::sync::OnceLock<std::sync::Weak<crate::extension::Activation>>>,
}
impl ProviderContext {
    pub fn new(environment: BTreeMap<String, String>, version: &str) -> Result<Self, Error> {
        Ok(Self {
            environment,
            version: version.into(),
            http: crate::exec::HttpClient::new(|| {
                crate::exec::http_client_builder()
                    .use_rustls_default()
                    .no_proxy()
                    .redirect(cyper::redirect::Policy::none())
                    .build()
            }),
            endpoints: BTreeMap::new(),
            workspace: None,
            plugins: Default::default(),
        })
    }
    pub fn at(&self, directory: &Path) -> Self {
        Self {
            workspace: Some(directory.to_path_buf()),
            plugins: if self.workspace.as_deref() == Some(directory) {
                self.plugins.clone()
            } else {
                Default::default()
            },
            ..self.clone()
        }
    }
    pub async fn shutdown(&self) {}
    pub async fn selected_model(
        &self,
        info: &model::Info,
        value: Option<&credential::Value>,
        selected: Option<&crate::resources::credential::Info>,
        claude: Option<&super::ClaudeHost>,
    ) -> Result<Model, Error> {
        self.selected_model_with_context(info, value, selected, claude, None)
            .await
    }
    pub async fn selected_model_with_context(
        &self,
        info: &model::Info,
        value: Option<&credential::Value>,
        selected: Option<&crate::resources::credential::Info>,
        claude: Option<&super::ClaudeHost>,
        context: Option<crate::tools::context::Context>,
    ) -> Result<Model, Error> {
        if info.provider_id.is_retired_route() {
            return Err(Error::ProviderRetired);
        }
        if info.provider_id.0.as_str() == Some(auth::grok::INTEGRATION)
            && !selected.is_some_and(|profile| {
                profile.integration_id().as_str() == Some(auth::grok::INTEGRATION)
                    && super::super::catalog::credential_matches_model(info, profile)
            })
        {
            return Err(Error::ProfileUnavailable);
        }
        if info.package.as_ref().and_then(|value| value.as_str())
            == Some(auth::claude::sdk::PACKAGE)
        {
            return super::from_catalog_model_with_claude_context(
                info, value, selected, claude, context,
            );
        }
        if matches!(value, Some(credential::Value::OAuth(value)) if value.method_id.as_lossless().as_str() == Some("claude-code"))
        {
            return super::from_catalog_model_with_claude_context(
                info, value, selected, claude, context,
            );
        }
        self.model(info, value).await
    }
    pub async fn model(
        &self,
        info: &model::Info,
        value: Option<&credential::Value>,
    ) -> Result<Model, Error> {
        if info.provider_id.is_retired_route() {
            return Err(Error::ProviderRetired);
        }
        if info.provider_id.0.as_str() == Some(auth::grok::INTEGRATION)
            && info.package.as_ref().and_then(|id| id.as_str()) != Some(ycoding_ai::grok::PACKAGE)
        {
            return Err(Error::UnsupportedPackage);
        }
        super::check_grok_access(info, value)?;
        if info.provider_id.0.as_str() == Some(auth::grok::INTEGRATION) {
            return route::from_catalog_model(info, value);
        }
        let mut configured = info.clone();
        let mut settings = info
            .settings
            .as_ref()
            .map(DomainEncode::encode)
            .unwrap_or_else(|| object(&[]));
        let metadata = match value {
            Some(credential::Value::Key(value)) => value.metadata.as_ref(),
            Some(credential::Value::OAuth(value)) => value.metadata.as_ref(),
            None => None,
        };
        if let Some(metadata) = metadata
            && let JsonValue::Object(fields) = &mut settings
        {
            for (name, value) in metadata.iter() {
                fields.insert(name.clone(), value.clone());
            }
        }
        if value.is_some()
            && let JsonValue::Object(fields) = &settings
        {
            let mut clean = ycoding_schema::JsonObject::new();
            for (name, value) in fields.iter().filter(|(name, _)| {
                !matches!(name.as_str(), Some("apiKey" | "authToken" | "accessToken"))
            }) {
                clean.insert(name.clone(), value.clone());
            }
            settings = JsonValue::Object(clean);
        }
        let family = family(info.package.as_ref().ok_or(Error::UnsupportedPackage)?)?;
        let key = match value {
            Some(credential::Value::Key(value)) => value.key.as_str(),
            Some(credential::Value::OAuth(value)) => value.access.as_str(),
            None => field(&settings, "apiKey")
                .and_then(text)
                .filter(|key| !key.is_empty())
                .or_else(|| {
                    vendor_env(family)
                        .and_then(|name| self.environment.get(name).map(String::as_str))
                }),
        }
        .map(str::to_owned);
        if let Some(key) = &key {
            crate::resources::catalog::set(&mut settings, "apiKey", key.encode());
        }
        configured.settings = Some(
            ycoding_schema::provider::Settings::decode(&settings)
                .map_err(|_| Error::InvalidSettings)?,
        );
        route::from_catalog_model(&configured, value).map(|model| self.model_endpoint(model))
    }
    fn model_endpoint(&self, mut model: Model) -> Model {
        if let Some(endpoint) = self.endpoints.get(&model.route.id) {
            Arc::make_mut(&mut model.route).endpoint.base_url = endpoint.clone();
        }
        model
    }
    pub fn user_agent(&self, provider: &str) -> String {
        format!(
            "ycoding/{} {provider} ({}; {})",
            self.version,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }
}
fn vendor_env(family: ProviderFamily) -> Option<&'static str> {
    Some(match family {
        ProviderFamily::OpenAI => "OPENAI_API_KEY",
        ProviderFamily::Anthropic => "ANTHROPIC_API_KEY",
        ProviderFamily::Google => "GOOGLE_GENERATIVE_AI_API_KEY",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::ProviderContext;
    use std::{collections::BTreeMap, path::Path, sync::Arc};

    #[test]
    fn plugin_binding_is_scoped_to_location_and_provider_generation() {
        let context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
        let first = context.at(Path::new("project-a"));
        assert!(!Arc::ptr_eq(&context.plugins, &first.plugins));
        assert!(Arc::ptr_eq(&first.plugins, &first.clone().plugins));
        assert!(Arc::ptr_eq(
            &first.plugins,
            &first.at(Path::new("project-a")).plugins
        ));
        assert!(!Arc::ptr_eq(
            &first.plugins,
            &first.at(Path::new("project-b")).plugins
        ));
        let restarted = ProviderContext::new(BTreeMap::new(), "fixture")
            .unwrap()
            .at(Path::new("project-a"));
        assert!(!Arc::ptr_eq(&first.plugins, &restarted.plugins));
    }

    #[compio::test]
    async fn legacy_antigravity_package_never_constructs_an_http_model() {
        use ycoding_schema::{
            credential, integration_id::IntegrationMethodId, provider, schema::NonNegativeInt,
        };

        let context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
        let mut info = crate::resources::catalog::empty_model(
            provider::Id("antigravity".into()),
            "gemini-4-neon".into(),
        )
        .unwrap();
        let oauth = credential::Value::OAuth(credential::OAuth {
            method_id: IntegrationMethodId::new("google").unwrap(),
            access: "fixture-access".into(),
            refresh: "fixture-refresh".into(),
            expires: NonNegativeInt::new(9_000_000).unwrap(),
            metadata: None,
        });
        for package in [
            "@ycoding-ai/ai/providers/antigravity",
            "aisdk:@ycoding-ai/ai/providers/antigravity",
            "@ai-sdk/openai",
        ] {
            info.package = Some(package.into());
            assert!(matches!(
                context.model(&info, Some(&oauth)).await,
                Err(super::Error::UnsupportedPackage)
            ));
        }
    }
}
