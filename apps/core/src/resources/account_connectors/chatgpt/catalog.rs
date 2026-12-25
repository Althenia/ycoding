use super::{
    AccountResolver, CODEX_APPS_SERVER_NAME, DEFAULT_PRODUCT_SKU_MCP, Endpoints, Error,
    PreparedAccount,
    client::{BatchApp, ChatGptBackendClient, RemotePlugin, RemotePluginMcpServer},
};
use crate::resources::mcp::client::{Connection, Hooks, ToolResult};
use futures_channel::mpsc::UnboundedSender;
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use maitake_sync::Mutex as AsyncMutex;
use ring::digest::{SHA256, digest};
use see::sync as watch;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, PoisonError},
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
    account_tag: Arc<str>,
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

type ListingKey = (String, LosslessString, i64, String);
type Listed = BTreeMap<ListingKey, CatalogSnapshot>;
static LISTED: LazyLock<Mutex<Listed>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Default)]
pub struct CatalogSnapshot {
    pub profile: Option<LosslessString>,
    pub credential_id: Option<LosslessString>,
    pub account_generation: Option<i64>,
    pub tools: Vec<ConnectorToolSpec>,
    pub plugins: Vec<PluginSummary>,
    pub failures: Vec<SourceFailure>,
}

impl CatalogSnapshot {
    fn keep(
        &mut self,
        listed: &CatalogSnapshot,
        account: &PreparedAccount,
        pending: &BTreeSet<String>,
    ) {
        let held = self
            .failures
            .iter()
            .filter(|failure| failure.retry)
            .map(|failure| failure.source.clone())
            .chain(pending.iter().cloned())
            .collect::<BTreeSet<_>>();
        if held.contains("app details") {
            for tool in &mut self.tools {
                if let Some(known) = listed.tools.iter().find(|known| known.same_operation(tool)) {
                    *tool = known.clone();
                }
            }
        }
        if held.contains("installed plugins") {
            self.plugins = listed.plugins.clone();
        }
        let kept = listed
            .tools
            .iter()
            .filter(|known| match &known.route {
                ToolRoute::CodexAppsGateway => {
                    held.contains(CODEX_APPS_SERVER_NAME) || pending.contains("app details")
                }
                ToolRoute::PluginMcp { server_name, .. } => {
                    held.contains("installed plugins")
                        || held.contains(&format!(
                            "plugin {}/{server_name}",
                            known.plugin_name.as_deref().unwrap_or_default()
                        ))
                }
            })
            .filter(|known| !account.is_connector_denied(&known.connector_id))
            .filter(|known| {
                !self.tools.iter().any(|tool| {
                    tool.registry_name == known.registry_name || tool.code_path == known.code_path
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        self.tools.extend(kept);
    }
}

type Tools = Result<(Vec<Value>, usize), Error>;

enum Source {
    Installed(Result<Vec<RemotePlugin>, Error>),
    Gateway(Tools),
    Server(usize, Tools),
    Details(Result<Vec<BatchApp>, Error>),
}

struct PluginServer {
    plugin_id: String,
    plugin_name: String,
    server: RemotePluginMcpServer,
    url: String,
    listed: Option<Vec<RawToolCandidate>>,
    failures: Failures,
}

fn plugin_connector_id(plugin_id: &str, server: &RemotePluginMcpServer) -> String {
    server
        .id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("plugin_{plugin_id}_{}", server.name))
}

impl PluginServer {
    fn source(&self) -> String {
        format!("plugin {}/{}", self.plugin_name, self.server.name)
    }

    fn list(&mut self, listed: Tools) {
        let source = self.source();
        let (tools, skipped) = match listed {
            Ok(listed) => listed,
            Err(error) => {
                self.failures.note(&source, &error);
                self.listed = Some(Vec::new());
                return;
            }
        };
        self.failures.skipped(&source, skipped);
        let connector_id = plugin_connector_id(&self.plugin_id, &self.server);
        let display_name = if self.server.name.is_empty() {
            self.plugin_name.clone()
        } else {
            self.server.name.clone()
        };
        let candidates = tools
            .into_iter()
            .filter_map(|tool| {
                let raw_name = tool.get("name").and_then(Value::as_str)?;
                Some(RawToolCandidate {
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
                        plugin_id: self.plugin_id.clone(),
                        server_name: self.server.name.clone(),
                        url: self.url.clone(),
                    },
                    plugin_id: Some(self.plugin_id.clone()),
                    plugin_name: Some(self.plugin_name.clone()),
                })
            })
            .collect();
        self.listed = Some(candidates);
    }
}

#[derive(Default)]
struct Loading {
    installed: Option<Failures>,
    plugins: Vec<PluginSummary>,
    plugin_by_app_id: BTreeMap<String, (String, String)>,
    app_ids: BTreeSet<String>,
    gateway: Option<(Vec<RawToolCandidate>, Failures)>,
    servers: Vec<PluginServer>,
    details_requested: bool,
    details: Option<(BTreeMap<String, BatchApp>, Failures)>,
}

impl Loading {
    fn install(&mut self, listed: Result<Vec<RemotePlugin>, Error>) {
        let mut failures = Failures::default();
        let installed = listed.unwrap_or_else(|error| {
            failures.note("installed plugins", &error);
            Vec::new()
        });
        self.installed = Some(failures);
        for plugin in &installed {
            let pid = plugin.effective_id().to_owned();
            if pid.is_empty() || plugin.enabled == Some(false) || plugin.installed == Some(false) {
                continue;
            }
            let app_ids = plugin.contributed_app_ids();
            for app_id in &app_ids {
                self.app_ids.insert(app_id.clone());
                self.plugin_by_app_id
                    .entry(app_id.clone())
                    .or_insert_with(|| (pid.clone(), plugin.name.clone()));
            }
            let release = plugin.release.as_ref();
            let mcp_names = release
                .map(|release| {
                    release
                        .mcp_servers
                        .iter()
                        .map(|server| server.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let skill_names = release
                .map(|release| {
                    release
                        .skills
                        .iter()
                        .map(|skill| skill.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for server in release.into_iter().flat_map(|release| &release.mcp_servers) {
                if let Some(url) = server.url.clone().filter(|url| !url.is_empty()) {
                    self.servers.push(PluginServer {
                        plugin_id: pid.clone(),
                        plugin_name: plugin.name.clone(),
                        server: server.clone(),
                        url,
                        listed: None,
                        failures: Failures::default(),
                    });
                }
            }
            self.plugins.push(PluginSummary {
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
    }

    fn list_gateway(&mut self, listed: Tools) {
        let mut failures = Failures::default();
        let mut candidates = Vec::new();
        match listed {
            Ok((tools, skipped)) => {
                failures.skipped(CODEX_APPS_SERVER_NAME, skipped);
                for tool in tools {
                    let Some(raw_name) = tool.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let meta = extract_tool_meta(&tool);
                    if let Some(id) = &meta.connector_id {
                        self.app_ids.insert(id.clone());
                    }
                    candidates.push(RawToolCandidate {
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
            Err(error) => failures.note(CODEX_APPS_SERVER_NAME, &error),
        }
        self.gateway = Some((candidates, failures));
    }

    fn describe(&mut self, listed: Result<Vec<BatchApp>, Error>) {
        let mut failures = Failures::default();
        let apps = listed
            .unwrap_or_else(|error| {
                failures.note("app details", &error);
                Vec::new()
            })
            .into_iter()
            .map(|app| (app.id.clone(), app))
            .collect();
        self.details = Some((apps, failures));
    }

    fn unauthorized(&self) -> bool {
        self.installed.iter().any(|failures| failures.unauthorized)
            || self
                .gateway
                .iter()
                .any(|(_, failures)| failures.unauthorized)
            || self
                .servers
                .iter()
                .any(|server| server.failures.unauthorized)
            || self
                .details
                .iter()
                .any(|(_, failures)| failures.unauthorized)
    }

    fn pending(&self) -> BTreeSet<String> {
        [
            (self.installed.is_none(), "installed plugins"),
            (self.gateway.is_none(), CODEX_APPS_SERVER_NAME),
            (self.details.is_none(), "app details"),
        ]
        .into_iter()
        .filter(|(pending, _)| *pending)
        .map(|(_, source)| source.to_owned())
        .chain(
            self.servers
                .iter()
                .filter(|server| server.listed.is_none())
                .map(PluginServer::source),
        )
        .collect()
    }

    fn snapshot(&self, account: &PreparedAccount) -> CatalogSnapshot {
        let described = self.details.is_some();
        let candidates = self
            .gateway
            .iter()
            .flat_map(|(candidates, _)| candidates)
            .filter(|candidate| {
                described
                    || candidate
                        .connector_name
                        .as_ref()
                        .is_some_and(|name| !name.is_empty())
            })
            .chain(
                self.servers
                    .iter()
                    .flat_map(|server| server.listed.iter().flatten()),
            )
            .cloned()
            .collect();
        let none = BTreeMap::new();
        let batch_by_id = self.details.as_ref().map_or(&none, |(apps, _)| apps);
        let failures = self
            .installed
            .iter()
            .chain(self.gateway.iter().map(|(_, failures)| failures))
            .chain(self.servers.iter().map(|server| &server.failures))
            .chain(self.details.iter().map(|(_, failures)| failures))
            .flat_map(|failures| failures.list.clone())
            .collect();
        CatalogSnapshot {
            profile: Some(account.profile.clone()),
            credential_id: Some(account.credential_id.clone()),
            account_generation: Some(account.account_generation),
            tools: build_tool_specs(account, candidates, batch_by_id, &self.plugin_by_app_id),
            plugins: self.plugins.clone(),
            failures,
        }
    }
}

struct CachedConnection {
    credential_id: LosslessString,
    account_generation: i64,
    account_id: String,
    token: String,
    url: String,
    plugin_headers: BTreeMap<String, String>,
    connection: Arc<Connection>,
}

#[derive(Default)]
struct CatalogState {
    snapshot: CatalogSnapshot,
    refresh_id: u64,
    refusals: BTreeMap<String, u64>,
}

impl CatalogState {
    fn revision(&self, name: &str) -> (u64, u64) {
        (
            self.refresh_id,
            self.refusals.get(name).copied().unwrap_or_default(),
        )
    }
}

pub struct Service {
    resolver: AccountResolver,
    endpoints: Endpoints,
    backend: ChatGptBackendClient,
    directory: PathBuf,
    version: String,
    connections: AsyncMutex<BTreeMap<String, CachedConnection>>,
    catalog: AsyncMutex<CatalogState>,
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
            catalog: AsyncMutex::new(CatalogState::default()),
        }
    }

    pub fn backend(&self) -> &ChatGptBackendClient {
        &self.backend
    }

    pub async fn resolve_account(&self) -> Result<PreparedAccount, Error> {
        self.resolver.resolve().await
    }

    pub async fn current_snapshot(&self) -> CatalogSnapshot {
        self.catalog.lock().await.snapshot.clone()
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

    pub(super) fn enabled(&self) -> bool {
        self.resolver.enabled()
    }

    fn listed_key(&self, account: &PreparedAccount) -> ListingKey {
        (
            self.endpoints.codex_apps_mcp_url(),
            account.credential_id.clone(),
            account.account_generation,
            token_digest(&account.account_id),
        )
    }

    pub(super) async fn known(&self) -> Option<(CatalogSnapshot, bool)> {
        let account = self.resolver.resolve().await.ok()?;
        let listed = LISTED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.listed_key(&account))
            .cloned();
        let listed_before = listed.is_some();
        let mut known = listed.unwrap_or_else(|| CatalogSnapshot {
            profile: Some(account.profile.clone()),
            credential_id: Some(account.credential_id.clone()),
            account_generation: Some(account.account_generation),
            ..CatalogSnapshot::default()
        });
        known
            .tools
            .retain(|tool| !account.is_connector_denied(&tool.connector_id));
        known.failures.clear();
        let mut catalog = self.catalog.lock().await;
        if catalog.refresh_id != 0 {
            return Some((catalog.snapshot.clone(), true));
        }
        catalog.snapshot = known.clone();
        Some((known, listed_before))
    }

    fn remember(
        &self,
        account: &PreparedAccount,
        snapshot: &mut CatalogSnapshot,
        pending: &BTreeSet<String>,
    ) {
        let key = self.listed_key(account);
        let mut listed = LISTED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = listed.get(&key) {
            snapshot.keep(known, account, pending);
        }
        listed.insert(key, snapshot.clone());
    }

    pub async fn refresh(&self) -> Result<CatalogSnapshot, Error> {
        self.reload(None).await
    }

    pub(super) async fn reload(
        &self,
        progress: Option<&UnboundedSender<CatalogSnapshot>>,
    ) -> Result<CatalogSnapshot, Error> {
        let refresh_id = {
            let mut catalog = self.catalog.lock().await;
            catalog.refresh_id += 1;
            catalog.refusals.clear();
            catalog.refresh_id
        };
        let mut account = match self.resolver.resolve().await {
            Ok(account) => account,
            Err(Error::Disabled) => {
                let url = self.endpoints.codex_apps_mcp_url();
                LISTED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|(listed, ..), _| listed != &url);
                self.close().await;
                let empty = CatalogSnapshot::default();
                let mut catalog = self.catalog.lock().await;
                if catalog.refresh_id == refresh_id {
                    catalog.snapshot = empty.clone();
                }
                return Ok(empty);
            }
            Err(error) => return Err(error),
        };

        let (mut snapshot, mut unauthorized) = self.load(&account, progress, refresh_id).await?;
        if unauthorized
            && let Ok(renewed) = self
                .resolver
                .resolve_rejected(Some(&account.access_token))
                .await
            && renewed.access_token != account.access_token
        {
            if !renewed.same_identity(&account) || renewed.profile != account.profile {
                return Err(Error::ProfileChanged);
            }
            account = renewed;
            (snapshot, unauthorized) = self.load(&account, progress, refresh_id).await?;
        }
        self.publish(
            &account,
            refresh_id,
            &mut snapshot,
            &BTreeSet::new(),
            unauthorized,
        )
        .await?;
        for failure in &snapshot.failures {
            tracing::warn!(
                server = %failure.source,
                reason = %failure.reason,
                "ChatGPT connector source failed"
            );
        }
        Ok(snapshot)
    }

    async fn current_account(&self, account: &PreparedAccount) -> Result<PreparedAccount, Error> {
        let current = self.resolver.resolve().await?;
        if !current.same_identity(account)
            || current.profile != account.profile
            || current.access_token != account.access_token
        {
            return Err(Error::ProfileChanged);
        }
        Ok(current)
    }

    async fn publish(
        &self,
        account: &PreparedAccount,
        refresh_id: u64,
        snapshot: &mut CatalogSnapshot,
        pending: &BTreeSet<String>,
        unauthorized: bool,
    ) -> Result<(), Error> {
        let current = self.current_account(account).await?;
        let mut catalog = self.catalog.lock().await;
        if current.connectors != account.connectors || catalog.refresh_id != refresh_id {
            return Err(Error::Configuration(
                "The ChatGPT connector listing was superseded".into(),
            ));
        }
        if unauthorized {
            LISTED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.listed_key(account));
        } else {
            self.remember(account, snapshot, pending);
        }
        catalog.snapshot = snapshot.clone();
        Ok(())
    }

    async fn live_tools(&self, connection: &Arc<Connection>) -> Tools {
        match connection.valid_tools().await {
            Ok(listed) => Ok(listed),
            Err(error) => {
                self.connections
                    .lock()
                    .await
                    .retain(|_, cached| !Arc::ptr_eq(&cached.connection, connection));
                let _ = connection.close().await;
                Err(Error::Mcp(error.to_string()))
            }
        }
    }

    async fn gateway_tools(&self, account: &PreparedAccount, url: &str) -> Tools {
        let connection = self.gateway_connection(account, url).await?;
        self.live_tools(&connection).await
    }

    async fn server_tools(
        &self,
        account: &PreparedAccount,
        plugin_id: String,
        server: RemotePluginMcpServer,
        url: String,
    ) -> Tools {
        let connection = self
            .plugin_mcp_connection(account, &plugin_id, &server.name, &url, &server.headers)
            .await?;
        self.live_tools(&connection).await
    }

    async fn load(
        &self,
        account: &PreparedAccount,
        progress: Option<&UnboundedSender<CatalogSnapshot>>,
        refresh_id: u64,
    ) -> Result<(CatalogSnapshot, bool), Error> {
        let gateway_url = self.endpoints.codex_apps_mcp_url();
        let mut loading = Loading::default();
        let mut sources = FuturesUnordered::<BoxFuture<'_, Source>>::new();
        sources.push(
            async { Source::Installed(self.backend.list_installed_plugins(account).await) }.boxed(),
        );
        sources.push(
            async { Source::Gateway(self.gateway_tools(account, &gateway_url).await) }.boxed(),
        );
        while let Some(source) = sources.next().await {
            match source {
                Source::Installed(listed) => {
                    loading.install(listed);
                    for (index, server) in loading.servers.iter_mut().enumerate() {
                        if !self.is_allowed_mcp_url(&server.url) {
                            server.listed = Some(Vec::new());
                            continue;
                        }
                        let listing = self.server_tools(
                            account,
                            server.plugin_id.clone(),
                            server.server.clone(),
                            server.url.clone(),
                        );
                        sources.push(async move { Source::Server(index, listing.await) }.boxed());
                    }
                }
                Source::Gateway(listed) => loading.list_gateway(listed),
                Source::Server(index, listed) => loading.servers[index].list(listed),
                Source::Details(listed) => loading.describe(listed),
            }
            if loading.installed.is_some()
                && loading.gateway.is_some()
                && !loading.details_requested
            {
                loading.details_requested = true;
                let ids = loading.app_ids.iter().cloned().collect::<Vec<_>>();
                sources.push(
                    async move {
                        Source::Details(self.backend.batch_apps(account, &ids, true).await)
                    }
                    .boxed(),
                );
            }
            if let Some(progress) = progress
                && !sources.is_empty()
                && !loading.unauthorized()
            {
                let mut partial = loading.snapshot(account);
                self.publish(account, refresh_id, &mut partial, &loading.pending(), false)
                    .await?;
                let _ = progress.unbounded_send(partial);
            }
        }
        Ok((loading.snapshot(account), loading.unauthorized()))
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
            || spec.account_tag.as_ref() != token_digest(&account.account_id).as_str()
        {
            return Err(Error::ProfileChanged);
        }
        match self
            .call_once(spec, &account, args.clone(), signal.clone())
            .await
        {
            Err(error)
                if error.unauthorized()
                    && (spec.route == ToolRoute::CodexAppsGateway
                        || matches!(error, Error::HttpStatus(401))) =>
            {
                let renewed = self
                    .resolver
                    .resolve_rejected(Some(&account.access_token))
                    .await?;
                if !renewed.same_identity(&account) || renewed.profile != account.profile {
                    return Err(Error::ProfileChanged);
                }
                if renewed.access_token == account.access_token {
                    return Err(error);
                }
                self.call_once(spec, &renewed, args, signal).await
            }
            other => other,
        }
    }

    async fn check_binding(
        &self,
        spec: &ConnectorToolSpec,
        account: &PreparedAccount,
    ) -> Result<(u64, u64), Error> {
        if account.is_connector_denied(&spec.connector_id) {
            return Err(Error::ConnectorDenied(spec.connector_id.clone()));
        }
        let catalog = self.catalog.lock().await;
        let current = &catalog.snapshot;
        if current.credential_id.as_ref() != Some(&account.credential_id)
            || current.account_generation != Some(account.account_generation)
            || current.profile.as_ref() != Some(&account.profile)
        {
            return Err(Error::ProfileChanged);
        }
        if !current.tools.iter().any(|tool| tool.same_operation(spec)) {
            return Err(spec.removed());
        }
        Ok(catalog.revision(&spec.registry_name))
    }

    async fn installed_server(
        &self,
        spec: &ConnectorToolSpec,
        account: &PreparedAccount,
        plugin_id: &str,
        server_name: &str,
        url: &str,
    ) -> Result<RemotePluginMcpServer, Error> {
        let installed = self.backend.list_installed_plugins(account).await?;
        let mut plugins = installed
            .into_iter()
            .filter(|plugin| plugin.effective_id() == plugin_id);
        let plugin = plugins.next().ok_or_else(|| spec.removed())?;
        if plugins.next().is_some()
            || plugin.installed == Some(false)
            || plugin.enabled == Some(false)
        {
            return Err(spec.removed());
        }
        let mut servers = plugin
            .release
            .into_iter()
            .flat_map(|release| release.mcp_servers)
            .filter(|server| server.name == server_name);
        let server = servers.next().ok_or_else(|| spec.removed())?;
        if servers.next().is_some()
            || server.url.as_deref() != Some(url)
            || !self.is_allowed_mcp_url(url)
            || plugin_connector_id(plugin_id, &server) != spec.connector_id
        {
            return Err(spec.removed());
        }
        Ok(server)
    }

    async fn confirm_operation(
        &self,
        connection: &Arc<Connection>,
        spec: &ConnectorToolSpec,
    ) -> Result<(), Error> {
        let (listed, _) = self.live_tools(connection).await?;
        let mut matching = listed
            .iter()
            .filter(|tool| tool["name"].as_str() == Some(spec.raw_tool_name.as_str()));
        let tool = matching.next().ok_or_else(|| spec.removed())?;
        if matching.next().is_some() || !spec.matches_live_tool(tool) {
            return Err(spec.removed());
        }
        Ok(())
    }

    async fn confirmed_connection(
        &self,
        spec: &ConnectorToolSpec,
        account: &PreparedAccount,
    ) -> Result<Arc<Connection>, Error> {
        match &spec.route {
            ToolRoute::CodexAppsGateway => {
                let connection = self
                    .gateway_connection(account, &self.endpoints.codex_apps_mcp_url())
                    .await?;
                self.confirm_operation(&connection, spec).await?;
                Ok(connection)
            }
            ToolRoute::PluginMcp {
                plugin_id,
                server_name,
                url,
            } => {
                let server = self
                    .installed_server(spec, account, plugin_id, server_name, url)
                    .await?;
                self.current_account(account).await?;
                let connection = self
                    .plugin_mcp_connection(account, plugin_id, server_name, url, &server.headers)
                    .await?;
                self.confirm_operation(&connection, spec).await?;
                self.current_account(account).await?;
                let current = self
                    .installed_server(spec, account, plugin_id, server_name, url)
                    .await?;
                if server.headers != current.headers || server.transport != current.transport {
                    return Err(spec.removed());
                }
                Ok(connection)
            }
        }
    }

    async fn call_once(
        &self,
        spec: &ConnectorToolSpec,
        account: &PreparedAccount,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<ToolResult, Error> {
        let revision = self.check_binding(spec, account).await?;
        let connection = match self.confirmed_connection(spec, account).await {
            Ok(connection) => connection,
            Err(error) => {
                let mut catalog = self.catalog.lock().await;
                if catalog.revision(&spec.registry_name) == revision {
                    *catalog
                        .refusals
                        .entry(spec.registry_name.clone())
                        .or_default() += 1;
                }
                if matches!(
                    error,
                    Error::ConnectorRemoved(_) | Error::ProfileChanged | Error::Disabled
                ) || error.unauthorized()
                {
                    return Err(error);
                }
                return Err(Error::ConnectorUnconfirmed(spec.connector_name.clone()));
            }
        };
        let current = self.current_account(account).await?;
        if self.check_binding(spec, &current).await? != revision {
            return Err(Error::ConnectorUnconfirmed(spec.connector_name.clone()));
        }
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
        let extra_headers = &BTreeMap::new();
        if let Some(existing) = self
            .cached_connection(&key, account, url, extra_headers)
            .await
        {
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
                    single_use_tool_grants: true,
                    ..Hooks::default()
                },
            )
            .await
            .map_err(|error| Error::Mcp(error.to_string()))?,
        );
        self.store_connection(key, account, url, extra_headers, connection.clone())
            .await;
        Ok(connection)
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
        if let Some(existing) = self
            .cached_connection(&key, account, url, extra_headers)
            .await
        {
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
                Hooks {
                    single_use_tool_grants: true,
                    ..Hooks::default()
                },
            )
            .await
            .map_err(|error| Error::Mcp(error.to_string()))?,
        );
        self.store_connection(key, account, url, extra_headers, connection.clone())
            .await;
        Ok(connection)
    }

    async fn cached_connection(
        &self,
        key: &str,
        account: &PreparedAccount,
        url: &str,
        extra_headers: &BTreeMap<String, String>,
    ) -> Option<Arc<Connection>> {
        let guard = self.connections.lock().await;
        guard.get(key).and_then(|cached| {
            (cached.credential_id == account.credential_id
                && cached.account_generation == account.account_generation
                && cached.account_id == account.account_id
                && cached.token == token_digest(&account.access_token)
                && cached.url == url
                && &cached.plugin_headers == extra_headers)
                .then(|| cached.connection.clone())
        })
    }

    async fn store_connection(
        &self,
        key: String,
        account: &PreparedAccount,
        url: &str,
        extra_headers: &BTreeMap<String, String>,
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
                    plugin_headers: extra_headers.clone(),
                    connection,
                },
            )
        };
        if let Some(old) = old {
            let _ = old.connection.close().await;
        }
    }
}

impl ConnectorToolSpec {
    fn removed(&self) -> Error {
        Error::ConnectorRemoved(self.connector_name.clone())
    }

    fn same_operation(&self, other: &Self) -> bool {
        self.account_tag == other.account_tag
            && self.registry_name == other.registry_name
            && self.connector_id == other.connector_id
            && self.raw_tool_name == other.raw_tool_name
            && self.route == other.route
            && self.input_schema == other.input_schema
            && self.output_schema == other.output_schema
    }

    fn matches_live_tool(&self, tool: &Value) -> bool {
        if tool["inputSchema"] != self.input_schema
            || tool.get("outputSchema") != self.output_schema.as_ref()
        {
            return false;
        }
        if [tool, &tool["_meta"]].into_iter().any(|fields| {
            ["enabled", "is_enabled", "isEnabled"].iter().any(|key| {
                fields
                    .get(*key)
                    .is_some_and(|value| value.as_bool() != Some(true))
            })
        }) {
            return false;
        }
        self.route != ToolRoute::CodexAppsGateway
            || extract_tool_meta(tool).connector_id.as_ref() == Some(&self.connector_id)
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

#[derive(Clone)]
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
    let account_tag: Arc<str> = token_digest(&account.account_id).into();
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
            account_tag: account_tag.clone(),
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
