pub mod catalog;
pub mod client;
pub mod instructions;
pub mod tools;

#[cfg(test)]
mod tests;

use crate::resources::{auth::integration::Registry as IntegrationRegistry, config};
use std::{fmt, path::PathBuf, sync::Arc};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, connection, credential};

pub const DEFAULT_BACKEND_BASE: &str = "https://chatgpt.com/backend-api";
pub const DEFAULT_PRODUCT_SKU_MCP: &str = "codex";
pub const DEFAULT_PRODUCT_SKU_APPS: &str = "codex";
pub const DEFAULT_PRODUCT_SKU_PLUGINS: &str = "ps";
pub const CODEX_APPS_SERVER_NAME: &str = "codex_apps";

pub use catalog::{CatalogSnapshot, ConnectorToolSpec, PluginSummary, Service, SourceFailure};
pub use client::{
    BatchApp, BatchAppToolSummary, ChatGptBackendClient, RemoteAppTemplate, RemotePlugin,
    RemotePluginListResponse, RemotePluginMcpServer, RemotePluginRelease, RemotePluginSkill,
};
pub use tools::{ChatGptTools, FirstWait, Listing};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    pub backend_base: String,
    pub mcp_url: Option<String>,
    pub allow_insecure_loopback: bool,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            backend_base: DEFAULT_BACKEND_BASE.to_owned(),
            mcp_url: None,
            allow_insecure_loopback: false,
        }
    }
}

impl Endpoints {
    pub fn codex_apps_mcp_url(&self) -> String {
        if let Some(override_url) = &self.mcp_url {
            return override_url.clone();
        }
        codex_apps_mcp_url(&self.backend_base)
    }
}

pub fn codex_apps_mcp_url(backend_base: &str) -> String {
    format!("{}/ps/mcp", backend_base.trim_end_matches('/'))
}

#[derive(Clone)]
pub struct PreparedAccount {
    pub credential_id: LosslessString,
    pub account_generation: i64,
    pub profile: LosslessString,
    pub account_id: String,
    pub access_token: String,
    pub connectors: Option<JsonObject>,
}

impl fmt::Debug for PreparedAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedAccount")
            .field("profile", &self.profile)
            .field("account_generation", &self.account_generation)
            .finish_non_exhaustive()
    }
}

impl PreparedAccount {
    pub fn is_connector_denied(&self, connector_id: &str) -> bool {
        self.connectors
            .as_ref()
            .and_then(|map| map.get(&LosslessString::from(connector_id)))
            .is_some_and(
                |value| matches!(value, JsonValue::String(text) if text.as_str() == Some("deny")),
            )
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        self.credential_id == other.credential_id
            && self.account_generation == other.account_generation
            && self.account_id == other.account_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Disabled,
    Configuration(String),
    ProfileChanged,
    ConnectorDenied(String),
    ConnectorRemoved(String),
    ConnectorUnconfirmed(String),
    HttpStatus(u16),
    Transport(String),
    InvalidResponse(String),
    Mcp(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => formatter.write_str("ChatGPT account connectors are disabled"),
            Self::Configuration(message) => formatter.write_str(message),
            Self::ProfileChanged => formatter
                .write_str("The ChatGPT connector profile changed; refresh the tool catalog"),
            Self::ConnectorDenied(connector) => write!(
                formatter,
                "ChatGPT connector \"{connector}\" is disabled by configuration; do not retry this connector"
            ),
            Self::ConnectorRemoved(connector) => write!(
                formatter,
                "ChatGPT connector \"{connector}\" is no longer connected to this account; search for the available tools again"
            ),
            Self::ConnectorUnconfirmed(connector) => write!(
                formatter,
                "Could not confirm that ChatGPT connector \"{connector}\" is still connected, so nothing was sent; try again shortly"
            ),
            Self::HttpStatus(status) => write!(
                formatter,
                "ChatGPT connector request rejected (HTTP {status})"
            ),
            Self::Transport(message) => formatter.write_str(message),
            Self::InvalidResponse(message) => formatter.write_str(message),
            Self::Mcp(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    pub fn unauthorized(&self) -> bool {
        match self {
            Self::HttpStatus(status) => *status == 401,
            Self::Mcp(message) => [
                "Transport send error: unexpected server response: HTTP 401 ",
                "Transport send error: authorization required: ",
                "Send message error unexpected server response: HTTP 401 ",
                "MCP server requires authentication: ",
            ]
            .into_iter()
            .any(|prefix| message.starts_with(prefix)),
            _ => false,
        }
    }
}

#[derive(Clone)]
pub struct AccountResolver {
    configuration: Arc<config::Configuration>,
    integration: IntegrationRegistry,
}

impl AccountResolver {
    pub fn new(
        configuration: Arc<config::Configuration>,
        integration: IntegrationRegistry,
    ) -> Self {
        Self {
            configuration,
            integration,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        match self.configuration.snapshot() {
            Ok(snapshot) => snapshot
                .chatgpt_connector()
                .is_some_and(|settings| settings.enabled),
            Err(_) => true,
        }
    }

    pub async fn resolve(&self) -> Result<PreparedAccount, Error> {
        self.resolve_rejected(None).await
    }

    pub async fn resolve_rejected(&self, rejected: Option<&str>) -> Result<PreparedAccount, Error> {
        let rejected = rejected.map(LosslessString::from);
        let snapshot = self.configuration.snapshot().map_err(|_| {
            Error::Configuration("ChatGPT connector configuration is unavailable".into())
        })?;
        let Some(settings) = snapshot.chatgpt_connector() else {
            return Err(Error::Disabled);
        };
        if !settings.enabled {
            return Err(Error::Disabled);
        }
        let integration = self
            .integration
            .get(&"openai".into())
            .map_err(|_| Error::Configuration("ChatGPT integration registry is unavailable".into()))?
            .ok_or_else(|| {
                Error::Configuration(
                    "ChatGPT connectors require a connected ChatGPT profile. Select the profile in account_connectors.chatgpt.profile."
                        .into(),
                )
            })?;
        let active = integration
            .connections
            .iter()
            .find_map(|value| match value {
                connection::Info::Credential(value) if value.active => Some(value.label.clone()),
                _ => None,
            });
        let target = settings.profile.or(active);
        let info = integration
            .connections
            .into_iter()
            .find_map(|value| match value {
                connection::Info::Credential(value)
                    if target.as_ref().map_or(value.active, |label| label == &value.label) =>
                {
                    Some(value)
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::Configuration(
                    "ChatGPT connectors require a connected ChatGPT profile. Select the profile in account_connectors.chatgpt.profile."
                        .into(),
                )
            })?;
        let (expected_id, label) = (info.id.0.clone(), info.label.clone());
        let credential_snapshot = self
            .integration
            .snapshot_with_rejected(
                connection::Info::Credential(info),
                chrono::Utc::now().timestamp_millis(),
                rejected.as_ref(),
            )
            .await
            .map_err(|_| {
                Error::Configuration(
                    "The selected ChatGPT profile is unavailable. Select the profile again.".into(),
                )
            })?;
        let stored = credential_snapshot.credential.ok_or_else(|| {
            Error::Configuration(
                "ChatGPT connectors require ChatGPT OAuth; API keys and other accounts are not supported."
                    .into(),
            )
        })?;
        if stored.id() != &expected_id || stored.integration_id() != &LosslessString::from("openai")
        {
            return Err(Error::Configuration(
                "The selected ChatGPT profile is unavailable. Select the profile again.".into(),
            ));
        }
        let secret = credential_snapshot.value.ok_or_else(|| {
            Error::Configuration(
                "ChatGPT connectors require ChatGPT OAuth; API keys and other accounts are not supported."
                    .into(),
            )
        })?;
        let credential::Value::OAuth(oauth) = secret
            .domain()
            .map_err(|_| Error::Configuration("Invalid ChatGPT credential".into()))?
        else {
            return Err(Error::Configuration(
                "ChatGPT connectors require ChatGPT OAuth; API keys and other accounts are not supported."
                    .into(),
            ));
        };
        if !matches!(
            oauth.method_id.as_lossless().as_str(),
            Some("chatgpt-browser" | "chatgpt-headless")
        ) {
            return Err(Error::Configuration(
                "ChatGPT connectors require ChatGPT OAuth; API keys and other accounts are not supported."
                    .into(),
            ));
        }
        let account_id = match oauth
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"accountID".into()))
        {
            Some(JsonValue::String(account)) if !account.is_empty() => account
                .to_utf8()
                .map_err(|_| Error::Configuration("Invalid ChatGPT account identity".into()))?,
            _ => {
                return Err(Error::Configuration(
                    "The selected ChatGPT profile has no account identity. Reconnect that profile."
                        .into(),
                ));
            }
        };
        let access_token = oauth
            .access
            .to_utf8()
            .map_err(|_| Error::Configuration("Invalid ChatGPT credential".into()))?;
        if access_token.is_empty() {
            return Err(Error::Configuration("Invalid ChatGPT credential".into()));
        }
        Ok(PreparedAccount {
            credential_id: expected_id,
            account_generation: stored.account_generation(),
            profile: label,
            account_id,
            access_token,
            connectors: settings.connectors,
        })
    }
}

pub fn build_service(
    configuration: Arc<config::Configuration>,
    integration: IntegrationRegistry,
    directory: PathBuf,
    version: String,
) -> Arc<Service> {
    Arc::new(Service::new(
        AccountResolver::new(configuration, integration),
        Endpoints::default(),
        directory,
        version,
    ))
}
