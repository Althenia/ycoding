use super::super::catalog::{field, merge_headers, models_dev::text, object};
use super::{Error, ProviderFamily, family};
use std::{collections::BTreeMap, ops::Bound, sync::Arc};
use ycoding_ai::{
    auth::{Auth, Credential, ProviderAuth},
    llm::{Defaults, Model},
    providers::{self, Api, Config, OpenAIConfig, Transport},
    route::Route,
};
use ycoding_schema::{DomainEncode, JsonObject, JsonValue, credential, model};

#[derive(Clone)]
pub struct ClaudeHost {
    pub accounts: super::super::auth::claude::Store,
    pub credentials: super::super::credential::Service,
    pub sessions: crate::session::store::Service,
    pub quota: super::quota::Service,
    pub settings: ycoding_ai::claude_code::Settings,
    pub policy: Option<crate::tools::context::policy::LeafPolicy>,
}

struct ClaudeAccount {
    host: ClaudeHost,
    expected: super::super::credential::Info,
    source: String,
}

impl ycoding_ai::claude_code::Account for ClaudeAccount {
    fn resolve(&self, force_refresh: bool) -> ycoding_ai::claude_code::Resolution<'_> {
        Box::pin(async move {
            self.host
                .credentials
                .current_account(&self.expected)
                .map_err(|_| ycoding_ai::claude_code::reconnect())?;
            let credentials = self
                .host
                .accounts
                .resolve(
                    &self.source,
                    chrono::Utc::now().timestamp_millis(),
                    force_refresh,
                )
                .await
                .map_err(|_| ycoding_ai::claude_code::reconnect())?
                .ok_or_else(ycoding_ai::claude_code::reconnect)?;
            self.host
                .credentials
                .current_account(&self.expected)
                .map_err(|_| ycoding_ai::claude_code::reconnect())?;
            Ok(ycoding_ai::claude_code::Credentials {
                access_token: ycoding_ai::auth::Secret::new(credentials.access_token),
                subscription_type: credentials.subscription_type,
            })
        })
    }
    fn billing_sample(&self, session: &str) -> Option<ycoding_schema::LosslessString> {
        let id = ycoding_schema::session::Id::new(session).ok()?;
        let snapshot = self.host.sessions.client.snapshot().ok()?;
        let first = crate::session::history::type_rows(
            &snapshot,
            &id,
            "user",
            Bound::Unbounded,
            Bound::Unbounded,
            ycoding_store::IndexOrder::Ascending,
            None,
            1,
        )
        .ok()?
        .into_iter()
        .next()?;
        let ycoding_schema::session_message::Info::User(user) = first.record.info().ok()? else {
            return None;
        };
        Some(ycoding_ai::claude_code::billing_sample(&user.text))
    }
    fn observe(
        &self,
        observation: ycoding_schema::provider_usage::Observation,
    ) -> Result<(), ycoding_ai::claude_code::ObservationError> {
        self.host
            .credentials
            .current_account(&self.expected)
            .map_err(|_| ycoding_ai::claude_code::ObservationError)?;
        self.host
            .quota
            .observe(observation, Some(super::account_identity(&self.expected)))
            .map_err(|_| ycoding_ai::claude_code::ObservationError)
    }
    fn profile_source(&self) -> Option<String> {
        Some(self.source.clone())
    }
    fn binding_recovery(
        &self,
        session: &str,
        provider: &ycoding_schema::LosslessString,
        model: &ycoding_schema::LosslessString,
    ) -> Result<bool, ycoding_ai::Error> {
        let session = ycoding_schema::session::Id::new(session)
            .map_err(|_| ycoding_ai::Error::invalid("Invalid session ID"))?;
        self.host
            .sessions
            .claude_binding(
                &session,
                provider,
                model,
                &super::account_identity(&self.expected),
            )
            .map_err(|_| ycoding_ai::Error::invalid("Unable to read Claude binding state"))
    }
    fn remember_binding<'a>(
        &'a self,
        session: &'a str,
        provider: &'a ycoding_schema::LosslessString,
        model: &'a ycoding_schema::LosslessString,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), ycoding_ai::Error>> + Send + 'a>,
    > {
        Box::pin(async move {
            let session = ycoding_schema::session::Id::new(session)
                .map_err(|_| ycoding_ai::Error::invalid("Invalid session ID"))?;
            self.host
                .sessions
                .remember_claude_binding(
                    &session,
                    provider,
                    model,
                    &super::account_identity(&self.expected),
                )
                .await
                .map_err(|_| ycoding_ai::Error::invalid("Unable to save Claude binding state"))
        })
    }
}

pub fn from_catalog_model_with_claude(
    info: &model::Info,
    value: Option<&credential::Value>,
    selected: Option<&super::super::credential::Info>,
    host: Option<&ClaudeHost>,
) -> Result<Model, Error> {
    from_catalog_model_with_claude_context(info, value, selected, host, None)
}

pub fn from_catalog_model_with_claude_context(
    info: &model::Info,
    value: Option<&credential::Value>,
    selected: Option<&super::super::credential::Info>,
    host: Option<&ClaudeHost>,
    context: Option<crate::tools::context::Context>,
) -> Result<Model, Error> {
    use super::super::auth::claude;
    super::check_grok_access(info, value)?;
    if info.package.as_ref().and_then(|value| value.as_str()) == Some(claude::sdk::PACKAGE) {
        let selected = selected
            .filter(|selected| super::super::catalog::credential_matches_model(info, selected))
            .ok_or(Error::ClaudeCliUnavailable)?;
        return claude::sdk::model(
            info,
            host.ok_or(Error::ClaudeCliUnavailable)?,
            selected,
            context,
        );
    }
    let managed = family(info.package.as_ref().ok_or(Error::UnsupportedPackage)?)?
        == ProviderFamily::Anthropic
        && (matches!(
            value,
            Some(credential::Value::OAuth(value))
                if value.method_id.as_lossless().as_str() == Some("claude-code")
        ) || info
            .settings
            .as_ref()
            .and_then(|settings| settings.0.get(&"apiKey".into()))
            .and_then(text)
            == Some("claude-code")
            && !matches!(value, Some(credential::Value::Key(_))));
    if !managed {
        return from_catalog_model(info, value);
    }
    let host = host.ok_or(Error::ProfileUnavailable)?;
    let selected = selected.ok_or(Error::ProfileUnavailable)?;
    host.credentials
        .current_account(selected)
        .map_err(|_| Error::ProfileUnavailable)?;
    let stored = selected
        .secret()
        .domain()
        .map_err(|_| Error::ProfileUnavailable)?;
    let source =
        super::super::auth::claude::credential_source(&stored).ok_or(Error::ProfileUnavailable)?;
    let Some(credential::Value::OAuth(value)) = value else {
        return Err(Error::ProfileUnavailable);
    };
    if value.method_id.as_lossless().as_str() != Some("claude-code")
        || value
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"authKind".into()))
            != Some(&JsonValue::String("claude-code".into()))
        || value
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"managed".into()))
            != Some(&JsonValue::Bool(true))
        || value
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"source".into()))
            .and_then(text)
            != Some(source)
        || value
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"requiresLogin".into()))
            == Some(&JsonValue::Bool(true))
    {
        return Err(Error::ProfileUnavailable);
    }
    let mut configured = info.clone();
    if let Some(settings) = &mut configured.settings {
        let mut fields = JsonObject::new();
        for (name, value) in settings
            .0
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), Some("apiKey" | "claudeCodeSource")))
        {
            fields.insert(name.clone(), value.clone());
        }
        settings.0 = fields;
    }
    let mut model = from_catalog_model(&configured, None)?;
    let mut route = ycoding_ai::claude_code::route(
        Arc::new(ClaudeAccount {
            host: host.clone(),
            expected: selected.clone(),
            source: source.into(),
        }),
        host.settings.clone(),
    );
    route.endpoint.base_url = model.route.endpoint.base_url.clone();
    route.provider = info.provider_id.clone();
    model.route = Arc::new(route);
    Ok(model)
}

fn grok(info: &model::Info, credential: Option<&credential::Value>) -> Result<Model, Error> {
    let Some(credential::Value::OAuth(value)) = credential else {
        return Err(Error::ProfileUnavailable);
    };
    if value.method_id.as_lossless().as_str() != Some(super::super::auth::grok::METHOD) {
        return Err(Error::ProfileUnavailable);
    }
    let settings = info
        .settings
        .as_ref()
        .map(|s| s.encode())
        .unwrap_or_else(|| object(&[]));
    let transport = field(&settings, "transport").map(text);
    if transport.is_some_and(|transport| !matches!(transport, Some("http" | "websocket"))) {
        return Err(Error::InvalidSettings);
    }
    let mut config = ycoding_ai::grok::Config::new(Credential::value(
        value.access.to_utf8().map_err(|_| Error::InvalidSettings)?,
    ));
    config.websocket = transport != Some(Some("http"));
    config.defaults = Defaults {
        output_limit: (info.limit.output.get() > 0).then(|| info.limit.output.get() as f64),
        context_limit: (info.limit.context.get() > 0).then(|| info.limit.context.get() as f64),
        provider_options: field(&settings, "providerOptions").cloned(),
        ..Defaults::default()
    };
    config.defaults.http.body = info.body.as_ref().map(DomainEncode::encode);
    let mut model = ycoding_ai::grok::model(info.model_id.clone(), config);
    model.provider = info.provider_id.clone();
    Arc::make_mut(&mut model.route).provider = info.provider_id.clone();
    Ok(model)
}

pub fn from_catalog_model(
    info: &model::Info,
    credential: Option<&credential::Value>,
) -> Result<Model, Error> {
    super::check_grok_access(info, credential)?;
    if info.provider_id.is_retired_route() {
        return Err(Error::ProviderRetired);
    }
    if info.provider_id.0.as_str() == Some(crate::tools::builtin::antigravity::PROVIDER_ID) {
        return Err(Error::UnsupportedPackage);
    }
    if matches!(credential, Some(credential::Value::OAuth(value)) if value.method_id.as_lossless().as_str() == Some("claude-code"))
    {
        return Err(Error::ClaudeCliUnavailable);
    }
    let package = info.package.as_ref().ok_or(Error::UnsupportedPackage)?;
    let family = family(package)?;
    if matches!(family, ProviderFamily::Compatible | ProviderFamily::Google)
        && matches!(credential, Some(credential::Value::OAuth(_)))
    {
        return Err(Error::ProfileUnavailable);
    }
    if family == ProviderFamily::Grok {
        return grok(info, credential);
    }
    let native = package.as_str().is_some_and(|p| !p.starts_with("aisdk:"));
    let settings = info
        .settings
        .as_ref()
        .map(|s| s.encode())
        .unwrap_or_else(|| object(&[]));
    if family == ProviderFamily::Anthropic
        && field(&settings, "apiKey").and_then(text) == Some("claude-code")
        && !matches!(credential, Some(credential::Value::Key(_)))
    {
        return Err(Error::ClaudeCliUnavailable);
    }
    if native
        && family == ProviderFamily::OpenAI
        && field(&settings, "transport")
            .is_some_and(|v| !matches!(text(v), Some("http" | "websocket")))
    {
        return Err(Error::InvalidSettings);
    }
    if package.as_str() == Some("@ycoding-ai/ai/providers/anthropic-compatible")
        && field(&settings, "baseURL")
            .and_then(text)
            .is_none_or(str::is_empty)
    {
        return Err(Error::InvalidSettings);
    }
    let key = match credential {
        Some(credential::Value::Key(value)) => Some(
            value
                .key
                .to_utf8()
                .map_err(|_| Error::InvalidSettings)?
                .trim()
                .to_owned(),
        ),
        Some(credential::Value::OAuth(value)) => {
            Some(value.access.to_utf8().map_err(|_| Error::InvalidSettings)?)
        }
        None => field(&settings, "apiKey")
            .or_else(|| field(&settings, "authToken"))
            .and_then(text)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    };
    if family == ProviderFamily::Anthropic
        && matches!(credential, Some(credential::Value::OAuth(_)))
        && !native
    {
        return Err(Error::UnsupportedPackage);
    }
    let auth = key
        .as_ref()
        .map(|key| Auth::bearer(Credential::value(key)))
        .unwrap_or(Auth::None);
    let namespace = match family {
        ProviderFamily::Anthropic => "anthropic",
        ProviderFamily::Google => "google",
        ProviderFamily::OpenRouter => "openrouter",
        ProviderFamily::OpenAI | ProviderFamily::Grok | ProviderFamily::Compatible => "openai",
    };
    let options = if native {
        field(&settings, "providerOptions").cloned()
    } else {
        match &settings {
            JsonValue::Object(settings) => {
                let mut options = JsonObject::new();
                for (key, value) in settings.iter().filter(|(key, _)| {
                    ![
                        "apiKey",
                        "authToken",
                        "accessToken",
                        "baseURL",
                        "claudeCodeSource",
                    ]
                    .iter()
                    .any(|name| *key == (*name).into())
                }) {
                    options.insert(key.clone(), value.clone());
                }
                (!options.is_empty()).then(|| object(&[(namespace, JsonValue::Object(options))]))
            }
            _ => None,
        }
    };
    let mut generated = JsonObject::new();
    if family == ProviderFamily::OpenAI && !matches!(credential, Some(credential::Value::OAuth(_)))
    {
        for (setting, header) in ycoding_ai::openai_options::SCOPE_HEADERS {
            if let Some(value @ JsonValue::String(_)) = field(&settings, setting) {
                generated.insert(header.into(), value.clone());
            }
        }
    }
    let generated = info
        .headers
        .as_ref()
        .map(|headers| merge_headers(&generated, headers))
        .unwrap_or(generated);
    let headers = Some(&generated)
        .as_ref()
        .map(|headers| {
            headers
                .iter()
                .map(|(key, value)| {
                    Ok((
                        key.to_utf8().map_err(|_| Error::InvalidSettings)?,
                        text(value).ok_or(Error::InvalidSettings)?.to_owned(),
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, Error>>()
        })
        .transpose()?
        .unwrap_or_default();
    let mut defaults = Defaults {
        output_limit: (info.limit.output.get() > 0).then(|| info.limit.output.get() as f64),
        context_limit: (info.limit.context.get() > 0).then(|| info.limit.context.get() as f64),
        provider_options: options,
        ..Defaults::default()
    };
    defaults.http.headers = headers;
    if family == ProviderFamily::Compatible
        && let Some(usage) = field(&settings, "includeUsage")
    {
        defaults.provider_options = Some(super::super::catalog::merge_json(
            defaults.provider_options.as_ref().unwrap_or(&object(&[])),
            &object(&[(
                "openai-compatible",
                object(&[("includeUsage", usage.clone())]),
            )]),
        ));
    }
    if family == ProviderFamily::Anthropic && !native {
        let existing = defaults
            .http
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("anthropic-beta"))
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        defaults
            .http
            .headers
            .retain(|name, _| !name.eq_ignore_ascii_case("anthropic-beta"));
        defaults.http.headers.insert(
            "anthropic-beta".into(),
            ycoding_ai::claude_code::merge_betas(existing.split(',').chain([
                "interleaved-thinking-2025-05-14",
                "fine-grained-tool-streaming-2025-05-14",
            ]))
            .join(","),
        );
    }
    defaults.http.body = info.body.as_ref().map(DomainEncode::encode);
    let mut common = Config::new(auth.clone());
    common.base_url = field(&settings, "baseURL")
        .and_then(text)
        .map(str::to_owned);
    common.defaults = defaults.clone();
    let api = info
        .api
        .as_ref()
        .map(|a| &a.0)
        .and_then(|a| a.as_str())
        .or_else(|| field(&settings, "api").and_then(text));
    let api = if package.as_str().is_some_and(|name| {
        name.strip_prefix("aisdk:")
            .unwrap_or(name)
            .ends_with("/responses")
    }) {
        Api::Responses
    } else if native && family == ProviderFamily::Compatible {
        Api::Chat
    } else if api == Some("responses") {
        Api::Responses
    } else {
        Api::Chat
    };
    let mut model = match family {
        ProviderFamily::Grok => {
            return Err(Error::ProfileUnavailable);
        }
        ProviderFamily::OpenAI if matches!(credential, Some(credential::Value::OAuth(value)) if matches!(value.method_id.as_lossless().as_str(),Some("chatgpt-browser"|"chatgpt-headless"))) =>
        {
            let mut config = ycoding_ai::openai_codex::Config::new(Credential::value(
                key.as_ref().ok_or(Error::ProfileUnavailable)?,
            ));
            config.account_id = credential.and_then(|value| match value {
                credential::Value::OAuth(value) => value
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get(&"accountID".into()))
                    .and_then(text)
                    .map(str::to_owned),
                _ => None,
            });
            config.websocket = field(&settings, "transport").and_then(text) == Some("websocket");
            config.defaults = defaults;
            ycoding_ai::openai_codex::model(info.model_id.clone(), config)
                .map_err(|_| Error::InvalidSettings)?
        }
        ProviderFamily::OpenAI if native => providers::openai(
            info.model_id.clone(),
            OpenAIConfig {
                common,
                organization: field(&settings, "organization")
                    .and_then(text)
                    .map(str::to_owned),
                project: field(&settings, "project")
                    .and_then(text)
                    .map(str::to_owned),
                transport: if field(&settings, "transport").and_then(text) == Some("websocket") {
                    Transport::WebSocket
                } else {
                    Transport::Http
                },
            },
        ),
        ProviderFamily::OpenAI => {
            let mut route = Route::openai_responses();
            route.auth = auth;
            if let Some(base) = common.base_url {
                route.endpoint.base_url = base;
            }
            let mut model = route.model(info.model_id.clone());
            model.defaults = defaults;
            model
        }
        ProviderFamily::Anthropic => {
            let provider_auth = if native && matches!(credential, Some(credential::Value::OAuth(_)))
            {
                ProviderAuth::Override(Auth::None)
            } else {
                key.as_ref()
                    .map(|key| ProviderAuth::ApiKey(Credential::value(key)))
                    .unwrap_or(ProviderAuth::Override(Auth::None))
            };
            let mut route = Route::anthropic_provider(provider_auth);
            if let Some(base) = common.base_url {
                route.endpoint.base_url = base;
            }
            let mut model = route.model(info.model_id.clone());
            model.defaults = defaults;
            model
        }
        ProviderFamily::Google => ycoding_ai::google::route(ycoding_ai::google::Config {
            api_key: key.map(Credential::value),
            auth: None,
            base_url: common.base_url,
            defaults,
        })
        .model(info.model_id.clone()),
        ProviderFamily::Compatible => {
            providers::compatible(info.model_id.clone(), info.provider_id.clone(), common, api)
                .map_err(|_| Error::InvalidSettings)?
        }
        ProviderFamily::OpenRouter => providers::openrouter(
            info.model_id.clone(),
            providers::OpenRouterConfig {
                common,
                reasoning: field(&settings, "reasoning").cloned(),
            },
        ),
    };
    if !native
        && let Some(package) = package.as_str()
        && let Some(provider) = crate::extension::provider::find(package)
    {
        let provider: std::sync::Arc<dyn ycoding_ai::route::ProcessAttempt> = provider;
        Arc::make_mut(&mut model.route).transport = ycoding_ai::route::Transport::Process(provider);
    }
    if model.route.protocol.id() == "openai-responses"
        && let Some(JsonValue::Object(options)) = &mut model.defaults.provider_options
        && let Some(JsonValue::Object(openai)) = options.get_mut(&"openai".into())
    {
        openai.remove(&"previousResponseId".into());
        openai.remove(&"continuationInputStart".into());
    }
    model.provider = info.provider_id.clone();
    Arc::make_mut(&mut model.route).provider = info.provider_id.clone();
    Ok(model)
}
