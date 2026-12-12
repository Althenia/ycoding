use super::{
    DEFAULT_PRODUCT_SKU_APPS, DEFAULT_PRODUCT_SKU_PLUGINS, Endpoints, Error, PreparedAccount,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use url::Url;

const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PAGES: usize = 16;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct DirectoryApp {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub logo_url: Option<String>,
    #[serde(default)]
    pub logo_url_dark: Option<String>,
    #[serde(default)]
    pub distribution_channel: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub app_metadata: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct DirectoryListResponse {
    #[serde(default)]
    apps: Vec<DirectoryApp>,
    #[serde(default)]
    next_token: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct BatchAppToolSummary {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_enabled: Option<bool>,
    #[serde(default)]
    pub disabled_reason: Option<String>,
    #[serde(default)]
    pub is_read_only: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct BatchApp {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub icon_dark_url: Option<String>,
    #[serde(default)]
    pub distribution_channel: Option<String>,
    #[serde(default)]
    pub tools: Vec<BatchAppToolSummary>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct GetAppsResponse {
    #[serde(default)]
    apps: Vec<BatchApp>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemotePluginMcpServer {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemoteAppTemplate {
    #[serde(default)]
    pub template_id: Option<String>,
    #[serde(default)]
    pub canonical_connector_id: Option<String>,
    #[serde(default)]
    pub materialized_app_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemotePluginSkill {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemotePluginRelease {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub app_ids: Vec<String>,
    #[serde(default)]
    pub app_templates: Vec<RemoteAppTemplate>,
    #[serde(default)]
    pub mcp_servers: Vec<RemotePluginMcpServer>,
    #[serde(default)]
    pub skills: Vec<RemotePluginSkill>,
    #[serde(default)]
    pub onboarding_skill_name: Option<String>,
    #[serde(default)]
    pub requires_local_executor: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemotePlugin {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub canonical_app_id: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub discoverability: Option<String>,
    #[serde(default)]
    pub installation_policy: Option<String>,
    #[serde(default)]
    pub authentication_policy: Option<String>,
    #[serde(default)]
    pub installed: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub release: Option<RemotePluginRelease>,
}

impl RemotePlugin {
    pub fn effective_id(&self) -> &str {
        if !self.id.is_empty() {
            &self.id
        } else {
            self.plugin_id.as_deref().unwrap_or_default()
        }
    }

    pub fn contributed_app_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(canonical) = &self.canonical_app_id
            && !canonical.is_empty()
        {
            ids.push(canonical.clone());
        }
        if let Some(release) = &self.release {
            for id in &release.app_ids {
                if !id.is_empty() && !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            for template in &release.app_templates {
                if let Some(canonical) = &template.canonical_connector_id
                    && !canonical.is_empty()
                    && !ids.contains(canonical)
                {
                    ids.push(canonical.clone());
                }
                for id in &template.materialized_app_ids {
                    if !id.is_empty() && !ids.contains(id) {
                        ids.push(id.clone());
                    }
                }
            }
        }
        ids
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RemotePluginListResponse {
    #[serde(default)]
    pub plugins: Vec<RemotePlugin>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

#[derive(Clone)]
pub struct ChatGptBackendClient {
    endpoints: Endpoints,
    http: crate::exec::HttpClient,
}

impl ChatGptBackendClient {
    pub fn new(endpoints: Endpoints) -> Self {
        Self {
            endpoints,
            http: crate::exec::HttpClient::no_redirect(),
        }
    }

    fn base(&self) -> &str {
        self.endpoints.backend_base.trim_end_matches('/')
    }

    fn check_url(&self, raw: &str) -> Result<Url, Error> {
        let parsed =
            Url::parse(raw).map_err(|_| Error::Transport("Invalid ChatGPT backend URL".into()))?;
        let allowed_scheme = parsed.scheme() == "https"
            || (self.endpoints.allow_insecure_loopback
                && parsed.scheme() == "http"
                && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")));
        if !allowed_scheme {
            return Err(Error::Transport(
                "ChatGPT backend URL must use HTTPS".into(),
            ));
        }
        Ok(parsed)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        account: &PreparedAccount,
        url: &str,
        product_sku: &str,
    ) -> Result<T, Error> {
        let parsed = self.check_url(url)?;
        let mut builder = self
            .http
            .get(parsed.as_str())
            .map_err(|_| Error::Transport("Failed to construct ChatGPT GET request".into()))?
            .bearer_auth(&account.access_token)
            .map_err(|_| Error::Transport("Invalid ChatGPT bearer token".into()))?
            .header("ChatGPT-Account-Id", &account.account_id)
            .map_err(|_| Error::Transport("Invalid ChatGPT account header".into()))?
            .header("OAI-Product-Sku", product_sku)
            .map_err(|_| Error::Transport("Invalid product SKU header".into()))?
            .header("Accept", "application/json")
            .map_err(|_| Error::Transport("Invalid accept header".into()))?;
        for (name, value) in ycoding_ai::openai_codex::headers() {
            builder = builder
                .header(name, value)
                .map_err(|_| Error::Transport("Invalid Codex identity header".into()))?;
        }
        self.execute_json(builder.build()).await
    }

    async fn post_json<B: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        account: &PreparedAccount,
        url: &str,
        product_sku: &str,
        body: &B,
    ) -> Result<T, Error> {
        let parsed = self.check_url(url)?;
        let payload = serde_json::to_vec(body).map_err(|_| {
            Error::InvalidResponse("Failed to serialize ChatGPT request body".into())
        })?;
        let mut builder = self
            .http
            .post(parsed.as_str())
            .map_err(|_| Error::Transport("Failed to construct ChatGPT POST request".into()))?
            .bearer_auth(&account.access_token)
            .map_err(|_| Error::Transport("Invalid ChatGPT bearer token".into()))?
            .header("ChatGPT-Account-Id", &account.account_id)
            .map_err(|_| Error::Transport("Invalid ChatGPT account header".into()))?
            .header("OAI-Product-Sku", product_sku)
            .map_err(|_| Error::Transport("Invalid product SKU header".into()))?
            .header("Content-Type", "application/json")
            .map_err(|_| Error::Transport("Invalid content-type header".into()))?
            .header("Accept", "application/json")
            .map_err(|_| Error::Transport("Invalid accept header".into()))?
            .body(payload);
        for (name, value) in ycoding_ai::openai_codex::headers() {
            builder = builder
                .header(name, value)
                .map_err(|_| Error::Transport("Invalid Codex identity header".into()))?;
        }
        self.execute_json(builder.build()).await
    }

    async fn execute_json<T: for<'de> Deserialize<'de>>(
        &self,
        request: cyper::Request,
    ) -> Result<T, Error> {
        let mut response = crate::exec::timeout(REQUEST_TIMEOUT, self.http.execute(request))
            .await
            .map_err(|_| Error::Transport("ChatGPT backend request timed out".into()))?
            .map_err(|_| Error::Transport("ChatGPT backend request failed".into()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::HttpStatus(status.as_u16()));
        }
        let declared = response
            .headers()
            .get(http::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        if declared
            .or(response.content_length())
            .is_some_and(|size| size > RESPONSE_LIMIT as u64)
        {
            return Err(Error::InvalidResponse(
                "ChatGPT backend response exceeded size limit".into(),
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.next().await {
            let chunk = chunk
                .map_err(|_| Error::Transport("ChatGPT backend response stream failed".into()))?;
            if chunk.len() > RESPONSE_LIMIT - bytes.len() {
                return Err(Error::InvalidResponse(
                    "ChatGPT backend response exceeded size limit".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::InvalidResponse("ChatGPT backend returned malformed JSON".into()))
    }

    pub async fn list_directory(
        &self,
        account: &PreparedAccount,
        workspace: bool,
    ) -> Result<Vec<DirectoryApp>, Error> {
        let path = if workspace {
            "/connectors/directory/list_workspace"
        } else {
            "/connectors/directory/list"
        };
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = Url::parse(&format!("{}{path}", self.base()))
                .map_err(|_| Error::Transport("Invalid directory URL".into()))?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("external_logos", "true");
                if let Some(token) = &cursor {
                    pairs.append_pair("token", token);
                }
            }
            let page: DirectoryListResponse = self
                .get_json(account, url.as_str(), DEFAULT_PRODUCT_SKU_APPS)
                .await?;
            all.extend(page.apps);
            match page.next_token {
                Some(next) if !next.is_empty() && cursor.as_deref() != Some(next.as_str()) => {
                    cursor = Some(next);
                }
                _ => break,
            }
        }
        Ok(all)
    }

    pub async fn batch_apps(
        &self,
        account: &PreparedAccount,
        app_ids: &[String],
        include_tools: bool,
    ) -> Result<Vec<BatchApp>, Error> {
        if app_ids.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(Serialize)]
        struct Body<'a> {
            app_ids: &'a [String],
            include_tools: bool,
        }
        let url = format!("{}/ps/apps/batch", self.base());
        let response: GetAppsResponse = self
            .post_json(
                account,
                &url,
                DEFAULT_PRODUCT_SKU_APPS,
                &Body {
                    app_ids,
                    include_tools,
                },
            )
            .await?;
        Ok(response.apps)
    }

    pub async fn list_installed_plugins(
        &self,
        account: &PreparedAccount,
    ) -> Result<Vec<RemotePlugin>, Error> {
        let mut url = Url::parse(&format!("{}/ps/plugins/installed", self.base()))
            .map_err(|_| Error::Transport("Invalid installed plugins URL".into()))?;
        url.query_pairs_mut()
            .append_pair("includeDisplayAssets", "true");
        let response: RemotePluginListResponse = self
            .get_json(account, url.as_str(), DEFAULT_PRODUCT_SKU_PLUGINS)
            .await?;
        Ok(response.plugins)
    }

    pub async fn list_plugins(
        &self,
        account: &PreparedAccount,
        scope: Option<&str>,
        limit: Option<u32>,
        page_token: Option<&str>,
    ) -> Result<RemotePluginListResponse, Error> {
        let mut url = Url::parse(&format!("{}/ps/plugins/list", self.base()))
            .map_err(|_| Error::Transport("Invalid plugins list URL".into()))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("includeDisplayAssets", "true");
            if let Some(scope) = scope
                && !scope.is_empty()
            {
                pairs.append_pair("scope", scope);
            }
            if let Some(limit) = limit {
                pairs.append_pair("limit", &limit.clamp(1, 100).to_string());
            }
            if let Some(token) = page_token
                && !token.is_empty()
            {
                pairs.append_pair("pageToken", token);
            }
        }
        self.get_json(account, url.as_str(), DEFAULT_PRODUCT_SKU_PLUGINS)
            .await
    }

    pub async fn search_plugins(
        &self,
        account: &PreparedAccount,
        query: &str,
        limit: Option<u32>,
    ) -> Result<RemotePluginListResponse, Error> {
        let mut url = Url::parse(&format!("{}/ps/plugins/search", self.base()))
            .map_err(|_| Error::Transport("Invalid plugins search URL".into()))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("q", query);
            pairs.append_pair("includeDisplayAssets", "true");
            if let Some(limit) = limit {
                pairs.append_pair("limit", &limit.clamp(1, 100).to_string());
            }
        }
        self.get_json(account, url.as_str(), DEFAULT_PRODUCT_SKU_PLUGINS)
            .await
    }

    pub async fn get_plugin(
        &self,
        account: &PreparedAccount,
        plugin_id: &str,
    ) -> Result<RemotePlugin, Error> {
        let mut url = Url::parse(&format!("{}/ps/plugins", self.base()))
            .map_err(|_| Error::Transport("Invalid plugin detail URL".into()))?;
        url.path_segments_mut()
            .map_err(|_| Error::Transport("Invalid plugin detail URL".into()))?
            .push(plugin_id);
        self.get_json(account, url.as_str(), DEFAULT_PRODUCT_SKU_PLUGINS)
            .await
    }
}
