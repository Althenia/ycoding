use super::{
    AccountResolver, CODEX_APPS_SERVER_NAME, DEFAULT_PRODUCT_SKU_MCP, Endpoints, Error,
    PreparedAccount,
    client::{BatchApp, ChatGptBackendClient, RemotePluginMcpServer},
};
use crate::resources::mcp::client::{Connection, Hooks, ToolResult};
use maitake_sync::Mutex as AsyncMutex;
use ring::digest::{SHA256, digest};
use see::sync as watch;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString,
    mcp::{OAuth, RemoteConfig, ServerConfig},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ToolRoute {
    CodexAppsGateway,
    PluginMcp {
        plugin_id: String,
        server_name: String,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorToolSpec {
    pub connector_id: String,
    pub connector_name: String,
    pub connector_slug: String,
    pub operation_slug: String,
    pub code_path: LosslessString,
    pub registry_name: String,
    pub permission_action: String,
    pub raw_tool_name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub route: ToolRoute,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub scope: Option<String>,
    pub installed: bool,
    pub app_ids: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub skills: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceFailure {
    pub source: String,
    pub reason: String,
    #[serde(skip)]
    pub retry: bool,
}

#[derive(Default)]
struct Failures {
    list: Vec<SourceFailure>,
    unauthorized: bool,
}

impl Failures {
    fn note(&mut self, source: &str, error: &Error) {
        self.unauthorized |= error.unauthorized();
        self.list.push(SourceFailure {
            source: source.to_owned(),
            reason: error.to_string(),
            retry: true,
        });
    }

    fn skipped(&mut self, source: &str, count: usize) {
        if count > 0 {
            self.list.push(SourceFailure {
                source: source.to_owned(),
                reason: format!("{count} tools with an invalid name or input schema were left out"),
                retry: false,
            });
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CatalogSnapshot {
    pub profile: Option<LosslessString>,
    pub credential_id: Option<LosslessString>,
    pub account_generation: Option<i64>,
    pub tools: Vec<ConnectorToolSpec>,
    pub plugins: Vec<PluginSummary>,
    pub failures: Vec<SourceFailure>,
}

struct CachedConnection {
    credential_id: LosslessString,
    account_generation: i64,
    account_id: String,
    token: String,
    url: String,
    connection: Arc<Connection>,
}

pub struct Service {
    resolver: AccountResolver,
    endpoints: Endpoints,
    backend: ChatGptBackendClient,
    directory: PathBuf,
    version: String,
    connections: AsyncMutex<BTreeMap<String, CachedConnection>>,
    snapshot: AsyncMutex<CatalogSnapshot>,
}

impl Service {
    pub fn new(
        resolver: AccountResolver,
        endpoints: Endpoints,
        directory: PathBuf,
        version: String,
    ) -> Self {
        let backend = ChatGptBackendClient::new(endpoints.clone());
        Self {
            resolver,
            endpoints,
            backend,
            directory,
            version,
            connections: AsyncMutex::new(BTreeMap::new()),
            snapshot: AsyncMutex::new(CatalogSnapshot::default()),
        }
    }

    pub fn backend(&self) -> &ChatGptBackendClient {
        &self.backend
    }

    pub async fn resolve_account(&self) -> Result<PreparedAccount, Error> {
        self.resolver.resolve().await
    }

    pub async fn current_snapshot(&self) -> CatalogSnapshot {
        self.snapshot.lock().await.clone()
    }

    pub async fn close(&self) {
        let connections = {
            let mut guard = self.connections.lock().await;
            std::mem::take(&mut *guard)
        };
        for (_, cached) in connections {
            let _ = cached.connection.close().await;
        }
    }

    pub async fn refresh(&self) -> Result<CatalogSnapshot, Error> {
        let account = match self.resolver.resolve().await {
            Ok(account) => account,
            Err(Error::Disabled) => {
                self.close().await;
                let empty = CatalogSnapshot::default();
                *self.snapshot.lock().await = empty.clone();
                return Ok(empty);
            }
            Err(error) => return Err(error),
        };

        let (mut snapshot, unauthorized) = self.load(&account).await;
        if unauthorized
            && let Ok(renewed) = self
                .resolver
                .resolve_rejected(Some(&account.access_token))
                .await
            && renewed.access_token != account.access_token
        {
            snapshot = self.load(&renewed).await.0;
        }
        for failure in &snapshot.failures {
            tracing::warn!(
                server = %failure.source,
                reason = %failure.reason,
                "ChatGPT connector source failed"
            );
        }
        *self.snapshot.lock().await = snapshot.clone();
        Ok(snapshot)
    }

    async fn load(&self, account: &PreparedAccount) -> (CatalogSnapshot, bool) {
        let mut failures = Failures::default();
        let installed_res = self.backend.list_installed_plugins(account).await;
        let installed_plugins = installed_res.unwrap_or_else(|error| {
            failures.note("installed plugins", &error);
            Vec::new()
        });
        let mut plugin_by_app_id = BTreeMap::<String, (String, String)>::new();
        let mut plugin_summaries = Vec::new();
        let mut plugin_mcp_servers = Vec::<(String, String, RemotePluginMcpServer)>::new();
        let mut batch_ids = BTreeSet::<String>::new();

        for plugin in &installed_plugins {
            let pid = plugin.effective_id().to_owned();
            if pid.is_empty() {
                continue;
            }
            let app_ids = plugin.contributed_app_ids();
            for app_id in &app_ids {
                batch_ids.insert(app_id.clone());
                plugin_by_app_id
                    .entry(app_id.clone())
                    .or_insert_with(|| (pid.clone(), plugin.name.clone()));
            }
            let mcp_names = plugin
                .release
                .as_ref()
                .map(|release| {
                    release
                        .mcp_servers
                        .iter()
                        .map(|server| server.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let skill_names = plugin
                .release
                .as_ref()
                .map(|release| {
                    release
                        .skills
                        .iter()
                        .map(|skill| skill.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if let Some(release) = &plugin.release {
                for server in &release.mcp_servers {
                    if server.url.as_deref().is_some_and(|url| !url.is_empty()) {
                        plugin_mcp_servers.push((pid.clone(), plugin.name.clone(), server.clone()));
                    }
                }
            }
            plugin_summaries.push(PluginSummary {
                id: pid,
                name: plugin.name.clone(),
                description: plugin.description.clone(),
                scope: plugin.scope.clone(),
                installed: plugin.installed.unwrap_or(true),
                app_ids,
                mcp_servers: mcp_names,
                skills: skill_names,
            });
        }

        let mut raw_entries = Vec::<RawToolCandidate>::new();

        let gateway_url = self.endpoints.codex_apps_mcp_url();
        let gateway = async {
            let connection = self.gateway_connection(account, &gateway_url).await?;
            connection
                .valid_tools()
                .await
                .map_err(|error| Error::Mcp(error.to_string()))
        };
        let plugin_servers = futures_util::future::join_all(plugin_mcp_servers.iter().filter_map(
            |(plugin_id, plugin_name, server)| {
                let url = server.url.as_deref()?;
                self.is_allowed_mcp_url(url).then_some(async move {
                    let listed = async {
                        let connection = self
                            .plugin_mcp_connection(
                                account,
                                plugin_id,
                                &server.name,
                                url,
                                &server.headers,
                            )
                            .await?;
                        connection
                            .valid_tools()
                            .await
                            .map_err(|error| Error::Mcp(error.to_string()))
                    }
                    .await;
                    (plugin_id, plugin_name, server, url, listed)
                })
            },
        ));
        let (gateway, plugin_servers) = futures_util::future::join(gateway, plugin_servers).await;

        match gateway {
            Ok((mcp_tools, skipped)) => {
                failures.skipped(CODEX_APPS_SERVER_NAME, skipped);
                for tool in mcp_tools {
                    let Some(raw_name) = tool.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let meta = extract_tool_meta(&tool);
                    if let Some(id) = &meta.connector_id {
                        batch_ids.insert(id.clone());
                    }
                    raw_entries.push(RawToolCandidate {
                        raw_tool_name: raw_name.to_owned(),
                        connector_id: meta.connector_id,
                        connector_name: meta.connector_name,
                        description: tool
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        input_schema: tool["inputSchema"].clone(),
                        output_schema: tool.get("outputSchema").cloned(),
                        route: ToolRoute::CodexAppsGateway,
                        plugin_id: None,
                        plugin_name: None,
                    });
                }
            }
            Err(error) => {
                self.forget(&format!("gateway:{gateway_url}")).await;
                failures.note(CODEX_APPS_SERVER_NAME, &error);
            }
        }

        for (plugin_id, plugin_name, server, url, listed) in plugin_servers {
            let source = format!("plugin {plugin_name}/{}", server.name);
            let (mcp_tools, skipped) = match listed {
                Ok(listed) => listed,
                Err(error) => {
                    self.forget(&format!("plugin:{plugin_id}:{}:{url}", server.name))
                        .await;
                    failures.note(&source, &error);
                    continue;
                }
            };
            failures.skipped(&source, skipped);
            let connector_id = server
                .id
                .clone()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("plugin_{plugin_id}_{}", server.name));
            let display_name = if server.name.is_empty() {
                plugin_name.clone()
            } else {
                server.name.clone()
            };
            for tool in mcp_tools {
                let Some(raw_name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                raw_entries.push(RawToolCandidate {
                    raw_tool_name: raw_name.to_owned(),
                    connector_id: Some(connector_id.clone()),
                    connector_name: Some(display_name.clone()),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    input_schema: tool["inputSchema"].clone(),
                    output_schema: tool.get("outputSchema").cloned(),
                    route: ToolRoute::PluginMcp {
                        plugin_id: plugin_id.clone(),
                        server_name: server.name.clone(),
                        url: url.to_owned(),
                    },
                    plugin_id: Some(plugin_id.clone()),
                    plugin_name: Some(plugin_name.clone()),
                });
            }
        }

        let batch_vec: Vec<String> = batch_ids.into_iter().collect();
        let batch_by_id: BTreeMap<String, BatchApp> = self
            .backend
            .batch_apps(account, &batch_vec, true)
            .await
            .unwrap_or_else(|error| {
                failures.note("app details", &error);
                Vec::new()
            })
            .into_iter()
            .map(|app| (app.id.clone(), app))
            .collect();

        let tools = build_tool_specs(account, raw_entries, &batch_by_id, &plugin_by_app_id);

        let snapshot = CatalogSnapshot {
            profile: Some(account.profile.clone()),
            credential_id: Some(account.credential_id.clone()),
            account_generation: Some(account.account_generation),
            tools,
            plugins: plugin_summaries,
            failures: failures.list,
        };
        (snapshot, failures.unauthorized)
    }

    pub async fn call_tool(
        &self,
        spec: &ConnectorToolSpec,
        expected_credential: &LosslessString,
        expected_generation: i64,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<ToolResult, Error> {
        let account = self.resolver.resolve().await?;
        if &account.credential_id != expected_credential
            || account.account_generation != expected_generation
        {
            return Err(Error::ProfileChanged);
        }
        if account.is_connector_denied(&spec.connector_id) {
            return Err(Error::ConnectorDenied(spec.connector_id.clone()));
        }
        match self
            .call_once(spec, &account, args.clone(), signal.clone())
            .await
        {
            Err(error) if error.unauthorized() => {
                let renewed = self
                    .resolver
                    .resolve_rejected(Some(&account.access_token))
                    .await?;
                if !renewed.same_identity(&account) || renewed.access_token == account.access_token
                {
                    return Err(error);
                }
                self.call_once(spec, &renewed, args, signal).await
            }
            other => other,
        }
    }

    async fn call_once(
        &self,
        spec: &ConnectorToolSpec,
        account: &PreparedAccount,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<ToolResult, Error> {
        let connection = match &spec.route {
            ToolRoute::CodexAppsGateway => {
                let gateway_url = self.endpoints.codex_apps_mcp_url();
                self.gateway_connection(account, &gateway_url).await?
            }
            ToolRoute::PluginMcp {
                plugin_id,
                server_name,
                url,
            } => {
                if !self.is_allowed_mcp_url(url) {
                    return Err(Error::Mcp("Plugin MCP URL must use HTTPS".into()));
                }
                self.plugin_mcp_connection(account, plugin_id, server_name, url, &BTreeMap::new())
                    .await?
            }
        };
        connection
            .call_tool(&spec.raw_tool_name, args, signal)
            .await
            .map_err(|error| Error::Mcp(error.to_string()))
    }

    fn is_allowed_mcp_url(&self, raw: &str) -> bool {
        let Ok(parsed) = url::Url::parse(raw) else {
            return false;
        };
        parsed.scheme() == "https"
            || (self.endpoints.allow_insecure_loopback
                && parsed.scheme() == "http"
                && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")))
    }

    async fn gateway_connection(
        &self,
        account: &PreparedAccount,
        url: &str,
    ) -> Result<Arc<Connection>, Error> {
        let key = format!("gateway:{url}");
        if let Some(existing) = self.cached_connection(&key, account, url).await {
            return Ok(existing);
        }
        let mut headers = JsonObject::new();
        headers.insert(
            "Authorization".into(),
            JsonValue::String(format!("Bearer {}", account.access_token).into()),
        );
        headers.insert(
            "ChatGPT-Account-Id".into(),
            JsonValue::String(account.account_id.as_str().into()),
        );
        headers.insert(
            "X-OpenAI-Product-Sku".into(),
            JsonValue::String(DEFAULT_PRODUCT_SKU_MCP.into()),
        );
        for (name, value) in ycoding_ai::openai_codex::headers() {
            headers.insert(name.into(), JsonValue::String(value.into()));
        }
        let config = ServerConfig::Remote(RemoteConfig {
            url: url.into(),
            headers: Some(headers),
            oauth: Some(OAuth::Disabled),
            disabled: Some(false),
            codemode: Some(true),
            timeout: None,
        });
        let connection = Arc::new(
            Connection::connect(
                CODEX_APPS_SERVER_NAME,
                &config,
                &self.directory,
                &self.version,
                &BTreeMap::new(),
                Hooks {
                    initialize: true,
                    ..Hooks::default()
                },
            )
            .await
            .map_err(|error| Error::Mcp(error.to_string()))?,
        );
        self.store_connection(key, account, url, connection.clone())
            .await;
        Ok(connection)
    }

    async fn forget(&self, key: &str) {
        let old = self.connections.lock().await.remove(key);
        if let Some(old) = old {
            let _ = old.connection.close().await;
        }
    }

    async fn plugin_mcp_connection(
        &self,
        account: &PreparedAccount,
        plugin_id: &str,
        server_name: &str,
        url: &str,
        extra_headers: &BTreeMap<String, String>,
    ) -> Result<Arc<Connection>, Error> {
        let key = format!("plugin:{plugin_id}:{server_name}:{url}");
        if let Some(existing) = self.cached_connection(&key, account, url).await {
            return Ok(existing);
        }
        let mut headers = JsonObject::new();
        for (name, value) in extra_headers {
            headers.insert(
                name.as_str().into(),
                JsonValue::String(value.as_str().into()),
            );
        }
        let config = ServerConfig::Remote(RemoteConfig {
            url: url.into(),
            headers: (!headers.is_empty()).then_some(headers),
            oauth: Some(OAuth::Disabled),
            disabled: Some(false),
            codemode: Some(true),
            timeout: None,
        });
        let server_label = format!("chatgpt_plugin_{server_name}");
        let connection = Arc::new(
            Connection::connect(
                &server_label,
                &config,
                &self.directory,
                &self.version,
                &BTreeMap::new(),
                Hooks::default(),
            )
            .await
            .map_err(|error| Error::Mcp(error.to_string()))?,
        );
        self.store_connection(key, account, url, connection.clone())
            .await;
        Ok(connection)
    }

    async fn cached_connection(
        &self,
        key: &str,
        account: &PreparedAccount,
        url: &str,
    ) -> Option<Arc<Connection>> {
        let guard = self.connections.lock().await;
        guard.get(key).and_then(|cached| {
            (cached.credential_id == account.credential_id
                && cached.account_generation == account.account_generation
                && cached.account_id == account.account_id
                && cached.token == token_digest(&account.access_token)
                && cached.url == url)
                .then(|| cached.connection.clone())
        })
    }

    async fn store_connection(
        &self,
        key: String,
        account: &PreparedAccount,
        url: &str,
        connection: Arc<Connection>,
    ) {
        let old = {
            let mut guard = self.connections.lock().await;
            guard.insert(
                key,
                CachedConnection {
                    credential_id: account.credential_id.clone(),
                    account_generation: account.account_generation,
                    account_id: account.account_id.clone(),
                    token: token_digest(&account.access_token),
                    url: url.to_owned(),
                    connection,
                },
            )
        };
        if let Some(old) = old {
            let _ = old.connection.close().await;
        }
    }
}

struct ExtractedMeta {
    connector_id: Option<String>,
    connector_name: Option<String>,
}

fn extract_tool_meta(tool: &Value) -> ExtractedMeta {
    let meta = tool.get("_meta").and_then(Value::as_object);
    let string_key = |keys: &[&str]| -> Option<String> {
        let object = meta?;
        for key in keys {
            if let Some(value) = object.get(*key).and_then(Value::as_str)
                && !value.trim().is_empty()
            {
                return Some(value.trim().to_owned());
            }
        }
        None
    };
    let connector_id = string_key(&["connector_id", "connectorId", "app_id", "appId"]);
    let connector_name = string_key(&[
        "connector_display_name",
        "connectorDisplayName",
        "connectorName",
        "connector_name",
        "app_name",
        "appName",
    ]);
    ExtractedMeta {
        connector_id,
        connector_name,
    }
}

struct RawToolCandidate {
    raw_tool_name: String,
    connector_id: Option<String>,
    connector_name: Option<String>,
    description: String,
    input_schema: Value,
    output_schema: Option<Value>,
    route: ToolRoute,
    plugin_id: Option<String>,
    plugin_name: Option<String>,
}

fn build_tool_specs(
    account: &PreparedAccount,
    candidates: Vec<RawToolCandidate>,
    batch_by_id: &BTreeMap<String, BatchApp>,
    plugin_by_app_id: &BTreeMap<String, (String, String)>,
) -> Vec<ConnectorToolSpec> {
    let mut specs = Vec::new();
    let mut used_paths = BTreeSet::<String>::new();

    for candidate in candidates {
        let connector_id = candidate
            .connector_id
            .clone()
            .unwrap_or_else(|| infer_connector_id(&candidate.raw_tool_name));
        if account.is_connector_denied(&connector_id) {
            continue;
        }
        let batch_app = batch_by_id.get(&connector_id);
        let display_name = candidate
            .connector_name
            .clone()
            .filter(|name| !name.is_empty())
            .or_else(|| {
                batch_app
                    .map(|app| app.name.clone())
                    .filter(|n| !n.is_empty())
            })
            .unwrap_or_else(|| connector_id.clone());

        let connector_slug = slug_segment(&display_name, "connector");
        // Never expose YCoding's own connector back into a local YCoding Session.
        if connector_slug.starts_with("ycoding") {
            continue;
        }
        // Reserve `plugins` and `library` namespaces for dedicated built-in surfaces.
        let connector_slug = if matches!(connector_slug.as_str(), "plugins" | "library") {
            format!("{connector_slug}_app")
        } else {
            connector_slug
        };

        let operation_base = strip_connector_prefix(&candidate.raw_tool_name, &connector_slug);
        let normalized = slug_segment(operation_base, "call");
        let mut operation_slug = normalized
            .strip_prefix(&connector_slug)
            .and_then(|rest| rest.strip_prefix('_'))
            .unwrap_or(&normalized)
            .to_owned();

        let mut code_path = format!("chatgpt.{connector_slug}.{operation_slug}");
        if !used_paths.insert(code_path.clone()) {
            let suffix = short_hash(&format!("{connector_id}\0{}", candidate.raw_tool_name), 8);
            operation_slug = truncate_with_suffix(&operation_slug, &suffix, 64);
            code_path = format!("chatgpt.{connector_slug}.{operation_slug}");
            used_paths.insert(code_path.clone());
        }

        let permission_action = permission_action(&connector_id, &candidate.raw_tool_name);
        let registry_name = permission_action.clone();

        let (plugin_id, plugin_name) = match (candidate.plugin_id, candidate.plugin_name) {
            (Some(pid), Some(pname)) => (Some(pid), Some(pname)),
            _ => match plugin_by_app_id.get(&connector_id) {
                Some((pid, pname)) => (Some(pid.clone()), Some(pname.clone())),
                None => (None, None),
            },
        };

        let description = if candidate.description.is_empty() {
            format!("{display_name}: {}", candidate.raw_tool_name)
        } else if candidate
            .description
            .to_ascii_lowercase()
            .starts_with(&display_name.to_ascii_lowercase())
        {
            candidate.description
        } else {
            format!("{display_name}: {}", candidate.description)
        };

        specs.push(ConnectorToolSpec {
            connector_id,
            connector_name: display_name,
            connector_slug,
            operation_slug,
            code_path: LosslessString::from(code_path),
            registry_name,
            permission_action,
            raw_tool_name: candidate.raw_tool_name,
            description,
            input_schema: candidate.input_schema,
            output_schema: candidate.output_schema,
            route: candidate.route,
            plugin_id,
            plugin_name,
        });
    }

    specs
}

fn infer_connector_id(raw_tool_name: &str) -> String {
    if let Some((prefix, _)) = raw_tool_name.split_once("__")
        && !prefix.is_empty()
    {
        return prefix.to_owned();
    }
    if let Some((prefix, _)) = raw_tool_name.split_once('.')
        && !prefix.is_empty()
    {
        return prefix.to_owned();
    }
    CODEX_APPS_SERVER_NAME.to_owned()
}

fn strip_connector_prefix<'a>(raw_tool_name: &'a str, connector_slug: &str) -> &'a str {
    if let Some((_, rest)) = raw_tool_name.split_once("__")
        && !rest.is_empty()
    {
        return rest;
    }
    if let Some(rest) = raw_tool_name
        .strip_prefix(connector_slug)
        .and_then(|s| s.strip_prefix('_').or_else(|| s.strip_prefix('.')))
        && !rest.is_empty()
    {
        return rest;
    }
    raw_tool_name
}

pub fn slug_segment(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut last_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_underscore = false;
        } else if !last_underscore && !out.is_empty() {
            out.push('_');
            last_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return fallback.to_owned();
    }
    if !out.as_bytes()[0].is_ascii_alphabetic() {
        out.insert_str(0, "c_");
    }
    if out.len() > 64 {
        out.truncate(64);
        while out.ends_with('_') {
            out.pop();
        }
    }
    out
}

fn truncate_with_suffix(base: &str, suffix: &str, max_len: usize) -> String {
    let keep = max_len.saturating_sub(suffix.len() + 1);
    let mut prefix: String = base.chars().take(keep).collect();
    while prefix.ends_with('_') {
        prefix.pop();
    }
    if prefix.is_empty() {
        format!("c_{suffix}")
    } else {
        format!("{prefix}_{suffix}")
    }
}

pub fn short_hash(input: &str, hex_chars: usize) -> String {
    let hash = digest(&SHA256, input.as_bytes());
    let mut hex = String::with_capacity(hex_chars);
    for byte in hash.as_ref() {
        if hex.len() >= hex_chars {
            break;
        }
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex.truncate(hex_chars);
    hex
}

fn token_digest(token: &str) -> String {
    short_hash(token, 32)
}

pub fn permission_action(connector_id: &str, raw_tool_name: &str) -> String {
    let connector_part = slug_segment(connector_id, "connector");
    let tool_part = slug_segment(raw_tool_name, "tool");
    let hash = short_hash(&format!("{connector_id}\0{raw_tool_name}"), 12);
    format!("chatgpt_{connector_part}_{tool_part}_{hash}")
}
