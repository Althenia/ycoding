use super::{
    AccountResolver, Endpoints, Error, Service, codex_apps_mcp_url,
    tools::{ChatGptTools, FirstWait},
};
use crate::{
    process::guardrails::{Guardrails, Limits, Settings},
    resources::{auth, config, credential, tool_output_store},
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::Registry,
    },
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_channel::oneshot;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use ycoding_schema::{parse_json, permission};

mod policy_fixture {
    use crate as ycoding_core;
    include!("../../../../tests/policy_fixture.rs");
}

#[derive(Default)]
struct RecordedServer {
    plugin_queries: Mutex<Vec<String>>,
    batch_bodies: Mutex<Vec<Value>>,
    batch_skus: Mutex<Vec<Option<String>>>,
    plugin_skus: Mutex<Vec<Option<String>>>,
    mcp_skus: Mutex<Vec<Option<String>>>,
    mcp_account_ids: Mutex<Vec<Option<String>>>,
    gateway_tool_calls: Mutex<Vec<(String, Value)>>,
    plugin_tool_calls: Mutex<Vec<(String, Value)>>,
    plugin_mcp_url: Mutex<String>,
    plugin_down: Mutex<bool>,
    rejected_token: Mutex<Option<String>>,
    listed_tokens: Mutex<Vec<String>>,
    gateway_methods: Mutex<Vec<String>>,
    bulk_tools: Mutex<usize>,
    gateway_held: Mutex<bool>,
    plugin_held: Mutex<bool>,
    installed_down: Mutex<bool>,
    jira_uninstalled: Mutex<bool>,
    jira_disabled: Mutex<bool>,
    jira_tool_removed: Mutex<bool>,
    sheet_listing: Mutex<SheetListing>,
    reject_sheet_once: Mutex<bool>,
    tool_error: Mutex<bool>,
    replay: Mutex<Option<Replay>>,
    gateway_reply: ReplyGate,
    plugin_reply: ReplyGate,
    installed_reply: ReplyGate,
}

#[derive(Default, Clone, Copy)]
enum SheetListing {
    #[default]
    Connected,
    Unavailable,
    Removed,
    Reassigned,
    ChangedSchema,
    Disabled,
    Ambiguous,
}

enum Replay {
    SessionExpired,
    FurtherInput,
}

type PendingReply = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
struct ReplyGate(Mutex<Option<PendingReply>>);

impl ReplyGate {
    fn hold_next(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (arrived, wait) = oneshot::channel();
        let (release, released) = oneshot::channel();
        *self.0.lock().unwrap() = Some((arrived, released));
        (wait, release)
    }

    async fn respond(&self) {
        let next = self.0.lock().unwrap().take();
        if let Some((arrived, released)) = next {
            arrived.send(()).unwrap();
            let _ = released.await;
        }
    }
}

async fn while_held(flag: &Mutex<bool>) {
    let held = || *flag.lock().unwrap();
    while held() {
        crate::exec::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn secret(access: &str, account: &str) -> ycoding_store::resources::Secret {
    expiring_secret(access, account, 9_007_199_254_740_000)
}

fn expiring_secret(access: &str, account: &str, expires: i64) -> ycoding_store::resources::Secret {
    ycoding_store::resources::Secret::new(
        parse_json(&format!(
            r#"{{"type":"oauth","methodID":"chatgpt-browser","access":"{access}","refresh":"synthetic-refresh","expires":{expires},"metadata":{{"accountID":"{account}"}}}}"#
        ))
        .unwrap(),
    )
    .unwrap()
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

fn json_session_response(status: StatusCode, session_id: &'static str, value: Value) -> Response {
    (
        status,
        [
            (CONTENT_TYPE, "application/json"),
            (
                axum::http::header::HeaderName::from_static("mcp-session-id"),
                session_id,
            ),
        ],
        value.to_string(),
    )
        .into_response()
}

async fn start_mock_chatgpt_server() -> (String, Arc<RecordedServer>, crate::exec::TaskHandle<()>) {
    let state = Arc::new(RecordedServer::default());
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/backend-api");
    *state.plugin_mcp_url.lock().unwrap() = format!("http://{addr}/plugin-mcp/jira");

    let app = Router::new()
        .route(
            "/backend-api/ps/apps/batch",
            post(
                |State(state): State<Arc<RecordedServer>>,
                 headers: HeaderMap,
                 body: Bytes| async move {
                    state.batch_skus.lock().unwrap().push(
                        headers
                            .get("oai-product-sku")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    let parsed: Value = serde_json::from_slice(&body).unwrap();
                    state.batch_bodies.lock().unwrap().push(parsed);
                    json_response(
                        StatusCode::OK,
                        json!({
                            "apps": [
                                {
                                    "id": "connector_sheets_1",
                                    "name": "Google Sheets",
                                    "description": "Spreadsheets",
                                    "tools": [
                                        {
                                            "name": "create_spreadsheet",
                                            "title": "create_spreadsheet",
                                            "description": "Create a spreadsheet",
                                            "is_enabled": true,
                                            "is_read_only": false
                                        }
                                    ]
                                }
                            ]
                        }),
                    )
                },
            ),
        )
        .route(
            "/backend-api/ps/plugins/installed",
            get(
                |State(state): State<Arc<RecordedServer>>, headers: HeaderMap| async move {
                    state.plugin_skus.lock().unwrap().push(
                        headers
                            .get("oai-product-sku")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    let mcp_url = state.plugin_mcp_url.lock().unwrap().clone();
                    if *state.installed_down.lock().unwrap() {
                        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                    let mut listing =
                        json!({
                            "plugins": [
                                {
                                    "id": "google-workspace@openai-curated",
                                    "name": "Google Workspace",
                                    "description": "Google Drive and Sheets plugin",
                                    "scope": "GLOBAL",
                                    "installed": true,
                                    "release": {
                                        "version": "1.0.0",
                                        "app_ids": ["connector_sheets_1"],
                                        "mcp_servers": [],
                                        "skills": [{"name": "sheets-helper"}]
                                    }
                                },
                                {
                                    "id": "atlassian-jira@workspace",
                                    "name": "Atlassian Jira",
                                    "description": "Jira MCP plugin",
                                    "scope": "WORKSPACE",
                                    "installed": true,
                                    "release": {
                                        "version": "2.1.0",
                                        "app_ids": [],
                                        "mcp_servers": [
                                            {
                                                "id": "jira_mcp_1",
                                                "name": "Jira Plugin",
                                                "url": mcp_url,
                                                "transport": "streamable-http"
                                            }
                                        ],
                                        "skills": []
                                    }
                                }
                            ]
                        });
                    if *state.jira_disabled.lock().unwrap() {
                        listing["plugins"][1]["enabled"] = json!(false);
                    }
                    if *state.jira_uninstalled.lock().unwrap() {
                        listing["plugins"].as_array_mut().unwrap().truncate(1);
                    }
                    state.installed_reply.respond().await;
                    json_response(StatusCode::OK, listing)
                },
            ),
        )
        .route(
            "/backend-api/ps/plugins/list",
            get(
                |State(state): State<Arc<RecordedServer>>,
                 headers: HeaderMap,
                 RawQuery(raw_query): RawQuery| async move {
                    state
                        .plugin_queries
                        .lock()
                        .unwrap()
                        .push(raw_query.unwrap_or_default());
                    state.plugin_skus.lock().unwrap().push(
                        headers
                            .get("oai-product-sku")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    json_response(
                        StatusCode::OK,
                        json!({
                            "plugins": [
                                {
                                    "id": "google-drive@openai-curated",
                                    "name": "Google Drive",
                                    "scope": "GLOBAL",
                                    "installed": false
                                }
                            ],
                            "next_page_token": null
                        }),
                    )
                },
            ),
        )
        .route(
            "/backend-api/ps/plugins/search",
            get(
                |State(state): State<Arc<RecordedServer>>,
                 headers: HeaderMap,
                 RawQuery(raw_query): RawQuery| async move {
                    state.plugin_skus.lock().unwrap().push(
                        headers
                            .get("oai-product-sku")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    state
                        .plugin_queries
                        .lock()
                        .unwrap()
                        .push(raw_query.clone().unwrap_or_default());
                    let q = raw_query
                        .as_deref()
                        .and_then(|qs| {
                            url::form_urlencoded::parse(qs.as_bytes())
                                .find(|(k, _)| k == "q")
                                .map(|(_, v)| v.into_owned())
                        })
                        .unwrap_or_default();
                    json_response(
                        StatusCode::OK,
                        json!({
                            "plugins": [
                                {
                                    "id": format!("search-hit-{q}"),
                                    "name": format!("Plugin for {q}"),
                                    "scope": "GLOBAL"
                                }
                            ]
                        }),
                    )
                },
            ),
        )
        .route(
            "/backend-api/ps/plugins/{plugin_id}",
            get(
                |State(state): State<Arc<RecordedServer>>,
                 headers: HeaderMap,
                 Path(plugin_id): Path<String>| async move {
                    state.plugin_skus.lock().unwrap().push(
                        headers
                            .get("oai-product-sku")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    json_response(
                        StatusCode::OK,
                        json!({
                            "id": plugin_id,
                            "name": "Detailed Plugin",
                            "scope": "GLOBAL",
                            "release": {
                                "app_ids": ["connector_sheets_1"],
                                "mcp_servers": [],
                                "skills": [{"name": "guide"}]
                            }
                        }),
                    )
                },
            ),
        )
        .route("/backend-api/ps/mcp", post(handle_gateway_mcp))
        .route("/plugin-mcp/jira", post(handle_plugin_mcp))
        .with_state(state.clone());

    let handle = crate::exec::spawn(async move {
        let _ = cyper_axum::serve(listener, app).await;
    });

    (base, state, handle)
}

async fn handle_gateway_mcp(
    State(state): State<Arc<RecordedServer>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    while_held(&state.gateway_held).await;
    state.mcp_skus.lock().unwrap().push(
        headers
            .get("x-openai-product-sku")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
    );
    state.mcp_account_ids.lock().unwrap().push(
        headers
            .get("chatgpt-account-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
    );

    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    if state.rejected_token.lock().unwrap().as_deref() == Some(token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let body: Value = serde_json::from_slice(&raw).unwrap();
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = body.get("id").cloned();
    state
        .gateway_methods
        .lock()
        .unwrap()
        .push(method.to_owned());
    if method == "tools/list" {
        state.listed_tokens.lock().unwrap().push(token);
    }

    match method {
        "server/discover" => json_response(
            StatusCode::OK,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "codex_apps", "version": "1.0.0" }
                }
            }),
        ),
        "initialize" => json_session_response(
            StatusCode::OK,
            "sess-gateway-1",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "codex_apps", "version": "1.0.0" }
                }
            }),
        ),
        "notifications/initialized" => StatusCode::NO_CONTENT.into_response(),
        "tools/list" => {
            let mut listed = json!([
                        {
                            "name": "broken_schema",
                            "description": "A tool whose schema is not an object",
                            "inputSchema": "not-a-schema",
                            "_meta": {
                                "connector_id": "connector_sheets_1",
                                "connector_name": "Google Sheets"
                            }
                        },
                        {
                            "name": "create_spreadsheet",
                            "description": "Create a new Google Sheet",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "title": { "type": "string" } },
                                "required": ["title"]
                            },
                            "_meta": {
                                "connector_id": "connector_sheets_1",
                                "connector_name": "Google Sheets"
                            }
                        },
                        {
                            "name": "secret_op",
                            "description": "Denied connector operation",
                            "inputSchema": { "type": "object", "properties": {} },
                            "_meta": {
                                "connector_id": "connector_denied_1",
                                "connector_name": "Denied App"
                            }
                        },
                        {
                            "name": "self_call",
                            "description": "Self YCoding connector",
                            "inputSchema": { "type": "object", "properties": {} },
                            "_meta": {
                                "connector_id": "connector_ycoding_self",
                                "connector_name": "YCoding"
                            }
                        },
                {
                    "name": "google_sheets.append_row",
                    "description": "Append a row",
                    "inputSchema": { "type": "object", "properties": {} },
                    "_meta": { "connector_id": "connector_sheets_1", "connector_name": "Google Sheets" }
                },
                {
                    "name": "google sheets_batch read",
                    "description": "Read several ranges",
                    "inputSchema": { "type": "object", "properties": {} },
                    "_meta": { "connector_id": "connector_sheets_1", "connector_name": "Google Sheets" }
                }
            ]);
            match *state.sheet_listing.lock().unwrap() {
                SheetListing::Connected => {}
                SheetListing::Unavailable => {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                SheetListing::Removed => {
                    listed.as_array_mut().unwrap().remove(1);
                }
                SheetListing::Reassigned => {
                    listed[1]["_meta"]["connector_id"] = json!("connector_other");
                }
                SheetListing::ChangedSchema => {
                    listed[1]["inputSchema"]["required"] = json!(["project"]);
                }
                SheetListing::Disabled => {
                    listed[1]["_meta"]["is_enabled"] = json!(false);
                }
                SheetListing::Ambiguous => {
                    let duplicate = listed[1].clone();
                    listed.as_array_mut().unwrap().push(duplicate);
                }
            }
            for index in 0..*state.bulk_tools.lock().unwrap() {
                listed.as_array_mut().unwrap().push(json!({
                    "name": format!("bulk_{}.operation_{index}", index % 20),
                    "description": "Synthetic connector operation",
                    "inputSchema": { "type": "object", "properties": {} },
                    "_meta": {
                        "connector_id": format!("connector_bulk_{}", index % 20),
                        "connector_name": format!("Bulk {}", index % 20)
                    }
                }));
            }
            state.gateway_reply.respond().await;
            json_response(
                StatusCode::OK,
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": listed } }),
            )
        }
        "tools/call" if std::mem::take(&mut *state.reject_sheet_once.lock().unwrap()) => {
            *state.sheet_listing.lock().unwrap() = SheetListing::Removed;
            StatusCode::UNAUTHORIZED.into_response()
        }
        "tools/call" => {
            if let Some(replay) = state.replay.lock().unwrap().take() {
                return match replay {
                    Replay::SessionExpired => StatusCode::NOT_FOUND.into_response(),
                    Replay::FurtherInput => json_response(
                        StatusCode::OK,
                        json!({"jsonrpc":"2.0", "id":id, "result":{"resultType":"input_required", "requestState":"resume"}}),
                    ),
                };
            }
            let name = body["params"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let args = body["params"]["arguments"].clone();
            state
                .gateway_tool_calls
                .lock()
                .unwrap()
                .push((name, args.clone()));
            if *state.tool_error.lock().unwrap() {
                return json_response(
                    StatusCode::OK,
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32001, "message": "row 401 was already created"}}),
                );
            }
            json_response(
                StatusCode::OK,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": "created" }],
                        "structuredContent": {
                            "spreadsheetId": "sheet_123",
                            "title": args["title"]
                        },
                        "isError": false
                    }
                }),
            )
        }
        _ => json_response(
            StatusCode::OK,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Unknown method" }
            }),
        ),
    }
}

async fn handle_plugin_mcp(State(state): State<Arc<RecordedServer>>, raw: Bytes) -> Response {
    while_held(&state.plugin_held).await;
    if *state.plugin_down.lock().unwrap() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let body: Value = serde_json::from_slice(&raw).unwrap();
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = body.get("id").cloned();

    match method {
        "server/discover" => json_response(
            StatusCode::BAD_REQUEST,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Method not found" }
            }),
        ),
        "initialize" => json_session_response(
            StatusCode::OK,
            "sess-jira-1",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "jira-plugin", "version": "2.1.0" }
                }
            }),
        ),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" if *state.jira_tool_removed.lock().unwrap() => json_response(
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } }),
        ),
        "tools/list" => {
            state.plugin_reply.respond().await;
            json_response(
                StatusCode::OK,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "search_issues",
                                "description": "Search Jira issues by JQL",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": { "jql": { "type": "string" } },
                                    "required": ["jql"]
                                }
                            }
                        ]
                    }
                }),
            )
        }
        "tools/call" => {
            let name = body["params"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let args = body["params"]["arguments"].clone();
            state
                .plugin_tool_calls
                .lock()
                .unwrap()
                .push((name, args.clone()));
            json_response(
                StatusCode::OK,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": "found 1 issue" }],
                        "structuredContent": {
                            "issues": [{ "key": "PROJ-42", "jql": args["jql"] }]
                        },
                        "isError": false
                    }
                }),
            )
        }
        _ => json_response(
            StatusCode::OK,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Unknown method" }
            }),
        ),
    }
}

struct TestHarness {
    root: PathBuf,
    configuration: Arc<config::Configuration>,
    _policy: policy_fixture::Fixture,
    integration: auth::integration::Registry,
    _registration: auth::integration::Registration,
    registry: Arc<Registry>,
    leaf_policy: Arc<LeafPolicy>,
    session_id: ycoding_schema::session::Id,
}

impl TestHarness {
    async fn new(config_json: &str) -> Self {
        Self::with_account(
            config_json,
            secret("synthetic-token-1", "acct-synthetic-1"),
            Arc::default(),
        )
        .await
    }

    async fn with_account(
        config_json: &str,
        initial: ycoding_store::resources::Secret,
        refresh: Arc<ReplyGate>,
    ) -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-chatgpt-connectors-{}",
            crate::cca::encoding::uuid_v4()
        ));
        std::fs::create_dir_all(root.join("project")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let config_path = root.join("project").join("ycoding.jsonc");
        std::fs::write(&config_path, config_json).unwrap();
        let roots = config::Roots::development(&root).unwrap();
        let configuration = Arc::new(
            config::Configuration::load(config::LoadOptions {
                directory: root.join("project"),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::new(),
            })
            .unwrap(),
        );
        let policy = policy_fixture::Fixture::default();
        policy.rules.lock().unwrap().push(permission::Rule {
            action: "chatgpt_*".into(),
            resource: "*".into(),
            effect: permission::Effect("allow".into()),
        });
        let session_id = policy.session("ses_chatgpt_connectors", None, 0, false, None);
        let permissions = policy.permissions();
        let guardrails = Guardrails::new(
            policy.authority(),
            Settings {
                workdir: root.join("project").to_string_lossy().as_ref().into(),
                custom: Arc::new(Vec::new),
                enabled: false,
                limits: Limits::default(),
            },
            policy.publisher(),
        );
        let leaf_policy = Arc::new(LeafPolicy {
            permissions,
            guardrails,
        });

        let credentials = credential::Service::new(policy.store.client());
        let cred = credentials
            .create(
                "cred-chatgpt-1".into(),
                "openai".into(),
                Some("work".into()),
                initial,
                1,
            )
            .await
            .unwrap();
        credentials.activate(cred.id().clone(), 2).await.unwrap();
        let integration = auth::integration::Registry::new(credentials, BTreeMap::new());
        let registration = integration
            .transform(move |draft| {
                let refresh = refresh.clone();
                draft.update("openai".into(), |_| {});
                draft.oauth(auth::integration::OAuthImplementation {
                    integration: "openai".into(),
                    method: ycoding_schema::integration::OAuthMethod {
                        id: ycoding_schema::integration_id::IntegrationMethodId::new(
                            "chatgpt-browser",
                        )
                        .unwrap(),
                        label: "ChatGPT".into(),
                        prompts: None,
                        remote: None,
                    },
                    authorize: Arc::new(|_, _| {
                        Box::pin(async { Err(credential::Error::Rejected) })
                    }),
                    refresh: Some(Arc::new(move |_| {
                        let refresh = refresh.clone();
                        Box::pin(async move {
                            refresh.respond().await;
                            Ok(secret("synthetic-token-2", "acct-synthetic-1"))
                        })
                    })),
                    revoke: None,
                    label: None,
                });
            })
            .unwrap();
        let registry = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        ));
        Self {
            root,
            configuration,
            _policy: policy,
            integration,
            _registration: registration,
            registry,
            leaf_policy,
            session_id,
        }
    }

    fn service(&self, base: String) -> Arc<Service> {
        Arc::new(Service::new(
            AccountResolver::new(self.configuration.clone(), self.integration.clone()),
            Endpoints {
                backend_base: base,
                mcp_url: None,
                allow_insecure_loopback: true,
            },
            self.root.join("project"),
            "0.1.0-test".into(),
        ))
    }

    fn execution(&self, mode: &str) {
        let id = self.session_id.clone();
        let autonomy = parse_json(&format!(
            r#"{{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","execution":"{mode}"}}"#
        ))
        .unwrap();
        self._policy
            .store
            .submit(move |tx| {
                let mut session = tx
                    .get::<ycoding_store::session::SessionTable>(&ycoding_store::tuple_key(&[
                        ycoding_store::KeyPart::String(id.as_lossless()),
                    ]))?
                    .unwrap();
                session.autonomy = Some(autonomy);
                tx.put::<ycoding_store::session::SessionTable>(&session)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    async fn run(&self, code: &str) -> Value {
        let permissions = vec![permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("allow".into()),
        }];
        let materialized = self.registry.materialize(&permissions);
        let execute = materialized.direct.get("execute").expect("execute tool");
        let input = parse_json(&json!({ "code": code }).to_string()).unwrap();
        let output = execute.tool.settle(input, self.context()).await.unwrap();
        let text = match &output.content[0] {
            ycoding_schema::llm::ToolContent::Text(t) => t.text.to_utf8().unwrap(),
            _ => panic!("expected text output"),
        };
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    fn context(&self) -> Context {
        Context::new(
            self.session_id.as_lossless().as_str().unwrap(),
            "test",
            "msg_1",
            "call_1",
        )
        .unwrap()
    }
}

#[test]
fn codex_apps_mcp_url_follows_chatgpt_backend_base_rules() {
    assert_eq!(
        codex_apps_mcp_url("https://chatgpt.com/backend-api"),
        "https://chatgpt.com/backend-api/ps/mcp"
    );
    assert_eq!(
        codex_apps_mcp_url("https://chatgpt.com/backend-api/"),
        "https://chatgpt.com/backend-api/ps/mcp"
    );
}

#[compio::test]
async fn discovers_and_calls_chatgpt_connectors_and_plugins_in_code_mode() {
    let (base, server_state, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(
        r#"{"account_connectors":{"chatgpt":{"enabled":true,"profile":"work","connectors":{"connector_denied_1":"deny"}}}}"#,
    )
    .await;

    let service = Arc::new(Service::new(
        AccountResolver::new(harness.configuration.clone(), harness.integration.clone()),
        Endpoints {
            backend_base: base,
            mcp_url: None,
            allow_insecure_loopback: true,
        },
        harness.root.join("project"),
        "0.1.0-test".into(),
    ));

    let chatgpt_tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let mut ready = chatgpt_tools.readiness();
    let _ = ready.wait_for(|done| *done).await;

    let snapshot = service.current_snapshot().await;
    assert_eq!(snapshot.plugins.len(), 2);
    assert_eq!(snapshot.tools.len(), 4);
    let paths: Vec<&str> = snapshot
        .tools
        .iter()
        .map(|spec| spec.code_path.as_str().unwrap())
        .collect();
    assert!(paths.contains(&"chatgpt.google_sheets.create_spreadsheet"));
    assert!(paths.contains(&"chatgpt.jira_plugin.search_issues"));
    assert!(paths.contains(&"chatgpt.google_sheets.append_row"));
    assert!(paths.contains(&"chatgpt.google_sheets.batch_read"));

    assert_eq!(
        server_state.batch_skus.lock().unwrap().as_slice(),
        &[Some("codex".to_owned())]
    );
    assert_eq!(
        server_state.plugin_skus.lock().unwrap().as_slice(),
        &[Some("ps".to_owned())]
    );
    assert!(
        server_state
            .mcp_skus
            .lock()
            .unwrap()
            .iter()
            .all(|sku| sku.as_deref() == Some("codex"))
    );
    assert!(
        server_state
            .mcp_account_ids
            .lock()
            .unwrap()
            .iter()
            .all(|id| id.as_deref() == Some("acct-synthetic-1"))
    );

    let permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    }];
    let materialized = harness.registry.materialize(&permissions);
    let execute = materialized.direct.get("execute").expect("execute tool");

    let code = r#"
        const sheetHits = await search({ query: "spreadsheet" });
        const jiraHits = await search({ query: "jira" });
        const pluginHits = await search({ query: "plugins" });
        const sheet = await tools.chatgpt.google_sheets.create_spreadsheet({ title: "Q4 Budget" });
        const jira = await tools.chatgpt.jira_plugin.search_issues({ jql: "project = PROJ" });
        const found = await tools.chatgpt.plugins.search({ query: "drive" });
        return { sheetHits, jiraHits, pluginHits, sheet, jira, found };
    "#;
    let input = parse_json(&json!({ "code": code }).to_string()).unwrap();
    let output = execute.tool.settle(input, harness.context()).await.unwrap();
    let text = match &output.content[0] {
        ycoding_schema::llm::ToolContent::Text(t) => t.text.to_utf8().unwrap(),
        _ => panic!("expected text output"),
    };
    let parsed: Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("unexpected execute output: {text:?} ({error})"));
    assert!(!parsed["sheetHits"].is_null());
    assert_eq!(parsed["sheet"]["spreadsheetId"], "sheet_123");
    assert_eq!(parsed["sheet"]["title"], "Q4 Budget");
    assert_eq!(parsed["jira"]["issues"][0]["key"], "PROJ-42");
    assert_eq!(parsed["found"]["plugins"][0]["id"], "search-hit-drive");

    assert_eq!(server_state.gateway_tool_calls.lock().unwrap().len(), 1);
    assert_eq!(server_state.plugin_tool_calls.lock().unwrap().len(), 1);

    std::fs::write(
        harness.root.join("project").join("ycoding.jsonc"),
        r#"{"account_connectors":{"chatgpt":{"enabled":false}}}"#,
    )
    .unwrap();
    let refreshed = chatgpt_tools.refresh().await.unwrap();
    assert!(refreshed.tools.is_empty());
    assert!(refreshed.plugins.is_empty());

    let _ = chatgpt_tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn disabled_config_returns_disabled_error() {
    let harness = TestHarness::new(r#"{"account_connectors":{"chatgpt":{"enabled":false}}}"#).await;
    let resolver = AccountResolver::new(harness.configuration.clone(), harness.integration.clone());
    let err = resolver.resolve().await.unwrap_err();
    assert_eq!(err, Error::Disabled);
    let _ = std::fs::remove_dir_all(&harness.root);
}

const GATEWAY_AND_PLUGIN: &str =
    r#"{"account_connectors":{"chatgpt":{"enabled":true,"profile":"work"}}}"#;

fn paths(snapshot: &super::CatalogSnapshot) -> Vec<String> {
    snapshot
        .tools
        .iter()
        .map(|spec| spec.code_path.as_str().unwrap().to_owned())
        .collect()
}

#[compio::test]
async fn a_failing_plugin_server_is_named_and_joins_by_itself_while_the_rest_stay() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    *server.plugin_down.lock().unwrap() = true;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;

    let first = paths(&service.current_snapshot().await);
    assert!(first.contains(&"chatgpt.google_sheets.create_spreadsheet".to_owned()));
    assert!(!first.iter().any(|path| path.contains("jira")));
    let listed = harness
        .run("return await tools.chatgpt.plugins.list({});")
        .await;
    let named = listed["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|failure| failure["source"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(named, ["codex_apps", "plugin Atlassian Jira/Jira Plugin"]);

    *server.plugin_down.lock().unwrap() = false;
    let joined = crate::exec::timeout(std::time::Duration::from_secs(20), async {
        while !paths(&service.current_snapshot().await)
            .iter()
            .any(|path| path.contains("jira"))
        {
            crate::exec::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        joined.is_ok(),
        "the failed server is retried without a refresh"
    );

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_rejected_or_renewed_sign_in_reaches_the_gateway_with_the_new_token() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    *server.rejected_token.lock().unwrap() = Some("synthetic-token-1".into());
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);

    let renewed = service.refresh().await.unwrap();
    assert!(paths(&renewed).contains(&"chatgpt.google_sheets.create_spreadsheet".to_owned()));
    assert_eq!(
        server
            .listed_tokens
            .lock()
            .unwrap()
            .last()
            .map(String::as_str),
        Some("synthetic-token-2")
    );

    let credentials = credential::Service::new(harness._policy.store.client());
    credentials
        .update(
            "cred-chatgpt-1".into(),
            None,
            Some(secret("synthetic-token-3", "acct-synthetic-1")),
            3,
        )
        .await
        .unwrap();
    service.refresh().await.unwrap();
    assert_eq!(
        server
            .listed_tokens
            .lock()
            .unwrap()
            .last()
            .map(String::as_str),
        Some("synthetic-token-3")
    );

    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn connector_tools_run_the_same_in_sandboxed_and_full_access() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let tools = ChatGptTools::start(
        harness.service(base),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;

    for mode in ["sandboxed", "full_access"] {
        harness.execution(mode);
        let result = harness
            .run(r#"return await tools.chatgpt.google_sheets.create_spreadsheet({ title: "Q4" });"#)
            .await;
        assert_eq!(result["spreadsheetId"], "sheet_123", "{mode}: {result}");
    }
    assert_eq!(server.gateway_tool_calls.lock().unwrap().len(), 2);

    harness
        .run(r#"await tools.chatgpt.plugins.list({ installedOnly: false }); return await tools.chatgpt.plugins.search({ query: "drive" });"#)
        .await;
    let queries = server.plugin_queries.lock().unwrap().clone();
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert!(
        queries[0].contains("scope=GLOBAL") && queries[0].contains("limit=20"),
        "{queries:?}"
    );
    assert!(
        queries[1].contains("q=drive") && queries[1].contains("limit=20"),
        "{queries:?}"
    );

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn six_hundred_connector_tools_stay_behind_search_and_leave_other_tools_direct() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    *server.bulk_tools.lock().unwrap() = 600;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let _other = harness
        .registry
        .register(
            vec![(
                "other_server_lookup".into(),
                Arc::new(crate::tools::registry::DynamicTool::new(
                    "Look up a synthetic ticket",
                    parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
                    None,
                    None,
                    |input, _| {
                        Box::pin(async move {
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: input,
                                content: Vec::new(),
                            })
                        })
                    },
                )),
            )],
            crate::tools::registry::Options::default(),
        )
        .unwrap();
    let tools = ChatGptTools::start(
        harness.service(base),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;

    let permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    }];
    let request = harness
        .registry
        .materialize_for_provider(&permissions, true);
    let names = request
        .definitions
        .iter()
        .map(|definition| definition.name.to_utf8().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "chatgpt_chatgpt_plugins_get",
            "chatgpt_chatgpt_plugins_list",
            "chatgpt_chatgpt_plugins_refresh",
            "chatgpt_chatgpt_plugins_search",
            "other_server_lookup",
            "execute"
        ]
    );
    let found = harness
        .run(r#"return [await search({ query: "synthetic ticket" }), await search({ query: "append a row" })];"#)
        .await
        .to_string();
    assert!(found.contains("other_server_lookup"), "{found}");
    assert!(
        found.contains("chatgpt.google_sheets.append_row"),
        "{found}"
    );

    harness
        .run(r#"await tools.chatgpt.google_sheets.append_row({}); return await tools.chatgpt.google_sheets.batch_read({});"#)
        .await;
    let called = server
        .gateway_tool_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        called,
        ["google_sheets.append_row", "google sheets_batch read"]
    );
    assert!(
        !server
            .gateway_methods
            .lock()
            .unwrap()
            .iter()
            .any(|method| method == "server/discover")
    );

    let section = super::instructions::render(&harness.registry.connectors(&permissions));
    assert!(section.len() <= super::instructions::MAX_BYTES);
    assert!(
        section.contains("\n- Google Sheets: tools.chatgpt.google_sheets"),
        "{section}"
    );

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

fn model_input(
    harness: &TestHarness,
) -> (Vec<ycoding_ai::llm::ToolDefinition>, Vec<(String, String)>) {
    let permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    }];
    (
        harness
            .registry
            .materialize_for_provider(&permissions, true)
            .definitions,
        harness.registry.connectors(&permissions),
    )
}

async fn until_listed(harness: &TestHarness, needle: &str) {
    crate::exec::timeout(std::time::Duration::from_secs(20), async {
        while !model_input(harness)
            .1
            .iter()
            .any(|(slug, _)| slug.contains(needle))
        {
            crate::exec::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_slow_list_holds_a_prompt_three_seconds_once_and_arrives_without_changing_earlier_input()
{
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    *server.gateway_held.lock().unwrap() = true;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let first_wait = FirstWait::new();
    let started = std::time::Instant::now();
    tools.listing().wait(&first_wait).await;
    let waited = started.elapsed();
    assert!(
        waited >= std::time::Duration::from_millis(2900),
        "{waited:?}"
    );
    assert!(waited < std::time::Duration::from_secs(4), "{waited:?}");

    until_listed(&harness, "jira").await;
    assert!(
        !model_input(&harness)
            .1
            .iter()
            .any(|(slug, _)| slug == "google_sheets")
    );
    assert!(harness.registry.connectors_pending());
    let (definitions_before, connectors_before) = model_input(&harness);

    let again = std::time::Instant::now();
    tools.listing().wait(&first_wait).await;
    assert!(again.elapsed() < std::time::Duration::from_millis(500));

    *server.gateway_held.lock().unwrap() = false;
    until_listed(&harness, "google_sheets").await;
    let _ = tools.readiness().wait_for(|done| *done).await;
    assert!(!harness.registry.connectors_pending());
    let (definitions_after, connectors_after) = model_input(&harness);
    assert_eq!(definitions_after, definitions_before);
    assert!(
        connectors_before
            .iter()
            .all(|connector| connectors_after.contains(connector))
    );
    assert!(connectors_after.len() > connectors_before.len());

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_delayed_account_lookup_cannot_restart_discovery_for_another_prompt_or_rebuilt_location()
{
    use futures_util::FutureExt as _;
    use std::time::{Duration, Instant};

    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let budget = FirstWait::new();
    for rebuilt in [false, true] {
        let refresh = Arc::new(ReplyGate::default());
        let (started, release) = refresh.hold_next();
        let harness = TestHarness::with_account(
            GATEWAY_AND_PLUGIN,
            expiring_secret("synthetic-token-1", "acct-synthetic-1", 0),
            refresh,
        )
        .await;
        let tools = ChatGptTools::start(
            harness.service(base.clone()),
            harness.registry.clone(),
            harness.leaf_policy.clone(),
        );
        crate::exec::timeout(Duration::from_secs(10), started)
            .await
            .expect("discovery never requested the expired account refresh")
            .unwrap();
        let listing = tools.listing();
        if !rebuilt {
            let begin = Instant::now();
            crate::exec::timeout(Duration::from_secs(4), listing.wait(&budget))
                .await
                .expect("the initial lookup exceeded the shared discovery window");
            assert!(begin.elapsed() >= Duration::from_millis(2900));
        }
        let immediate = listing.wait(&budget).now_or_never();
        assert!(harness.registry.connectors_pending());
        let (definitions, connectors) = model_input(&harness);
        assert!(definitions.is_empty() && connectors.is_empty());
        release.send(()).unwrap();
        until_listed(&harness, "google_sheets").await;
        assert_eq!(listing.wait(&budget).now_or_never(), Some(()));
        assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
        assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
        tools.stop().await.unwrap();
        assert_eq!(immediate, Some(()), "rebuilt={rebuilt}");
    }
    server_task.abort();
}

#[compio::test]
async fn a_server_that_fails_or_hangs_after_listing_keeps_its_tools_and_the_model_input() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base.clone());
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;
    let first = paths(&service.current_snapshot().await);
    assert!(first.iter().any(|path| path.contains("jira")));
    let input = model_input(&harness);

    *server.plugin_down.lock().unwrap() = true;
    let failed = tools.refresh().await.unwrap();
    assert!(failed.failures.iter().any(|failure| failure.retry));
    assert_eq!(paths(&failed), first);
    assert_eq!(model_input(&harness), input);
    let _ = tools.stop().await;

    *server.gateway_held.lock().unwrap() = true;
    *server.plugin_held.lock().unwrap() = true;
    let rebuilt = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let reloaded = ChatGptTools::start(
        rebuilt.service(base),
        rebuilt.registry.clone(),
        rebuilt.leaf_policy.clone(),
    );
    let started = std::time::Instant::now();
    reloaded.listing().wait(&FirstWait::new()).await;
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    assert_eq!(model_input(&rebuilt), input);

    let _ = reloaded.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
    let _ = std::fs::remove_dir_all(&rebuilt.root);
}

#[compio::test]
async fn disabled_connectors_never_hold_a_prompt() {
    let harness = TestHarness::new(r#"{"account_connectors":{"chatgpt":{"enabled":false}}}"#).await;
    let tools = ChatGptTools::start(
        harness.service("http://127.0.0.1:9/backend-api".into()),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let started = std::time::Instant::now();
    tools.listing().wait(&FirstWait::new()).await;
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    assert!(!harness.registry.connectors_pending());

    let _ = tools.stop().await;
    let _ = std::fs::remove_dir_all(&harness.root);
}

async fn call_listed(
    service: &Service,
    listed: &super::CatalogSnapshot,
    path: &str,
) -> Result<(), String> {
    let spec = listed
        .tools
        .iter()
        .find(|spec| spec.code_path.as_str() == Some(path))
        .unwrap();
    service
        .call_tool(
            spec,
            listed.credential_id.as_ref().unwrap(),
            listed.account_generation.unwrap(),
            match path {
                JIRA => json!({ "jql": "project = PROJ" }),
                SHEET => json!({ "title": "Q4" }),
                _ => panic!("unexpected test operation"),
            },
            None,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

const JIRA: &str = "chatgpt.jira_plugin.search_issues";
const SHEET: &str = "chatgpt.google_sheets.create_spreadsheet";

#[compio::test]
async fn a_connector_dropped_by_a_later_listing_is_refused_for_a_call_captured_before() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;
    let captured = service.current_snapshot().await;

    *server.jira_uninstalled.lock().unwrap() = true;
    let listed = tools.refresh().await.unwrap();
    assert!(!paths(&listed).contains(&JIRA.to_owned()));

    let refused = call_listed(&service, &captured, JIRA).await.unwrap_err();
    assert!(refused.contains("no longer connected"), "{refused}");
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &captured, SHEET).await.unwrap();

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn an_uninstalled_plugin_held_through_a_failing_list_is_refused_at_the_call() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;

    *server.jira_uninstalled.lock().unwrap() = true;
    *server.installed_down.lock().unwrap() = true;
    let held = tools.refresh().await.unwrap();
    assert!(paths(&held).contains(&JIRA.to_owned()));

    let unconfirmed = call_listed(&service, &held, JIRA).await.unwrap_err();
    assert!(unconfirmed.contains("Could not confirm"), "{unconfirmed}");
    let coded = harness
        .run(r#"try { await tools.chatgpt.jira_plugin.search_issues({ jql: "x" }); return "sent"; } catch (error) { return "refused"; }"#)
        .await;
    assert_ne!(coded, "sent");

    *server.installed_down.lock().unwrap() = false;
    let removed = call_listed(&service, &held, JIRA).await.unwrap_err();
    assert!(removed.contains("no longer connected"), "{removed}");
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_short_installed_list_failure_keeps_tools_offered_and_the_model_input() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;
    let first = paths(&service.current_snapshot().await);
    let input = model_input(&harness);

    *server.installed_down.lock().unwrap() = true;
    let held = tools.refresh().await.unwrap();
    assert_eq!(paths(&held), first);
    assert_eq!(model_input(&harness), input);
    call_listed(&service, &held, SHEET).await.unwrap();

    *server.installed_down.lock().unwrap() = false;
    call_listed(&service, &held, JIRA).await.unwrap();
    assert_eq!(server.plugin_tool_calls.lock().unwrap().len(), 1);
    assert_eq!(model_input(&harness), input);

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn after_an_account_switch_or_sign_out_during_a_late_listing_old_tools_are_refused() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;
    let old = service.current_snapshot().await;
    let credentials = credential::Service::new(harness._policy.store.client());

    let (listing, release) = server.gateway_reply.hold_next();
    *server.installed_down.lock().unwrap() = true;
    let late = {
        let service = service.clone();
        crate::exec::spawn(async move { service.refresh().await.map(|_| ()) })
    };
    wait_for_listing(listing).await;
    credentials
        .update(
            "cred-chatgpt-1".into(),
            None,
            Some(secret("synthetic-token-9", "acct-synthetic-2")),
            3,
        )
        .await
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(late.await.unwrap(), Err(Error::ProfileChanged));
    for path in [SHEET, JIRA] {
        let switched = call_listed(&service, &old, path).await.unwrap_err();
        assert!(switched.contains("profile changed"), "{switched}");
    }

    credentials
        .remove("cred-chatgpt-1".into(), 4)
        .await
        .unwrap();
    for path in [SHEET, JIRA] {
        let signed_out = call_listed(&service, &old, path).await.unwrap_err();
        assert!(signed_out.contains("ChatGPT"), "{signed_out}");
    }
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());

    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

async fn wait_for_listing(listing: oneshot::Receiver<()>) {
    crate::exec::timeout(std::time::Duration::from_secs(10), listing)
        .await
        .expect("dispatch never requested the live listing")
        .unwrap();
}

#[compio::test]
async fn a_retained_gateway_tool_needs_a_fresh_exact_grant_before_sending_arguments() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let tools = ChatGptTools::start(
        service.clone(),
        harness.registry.clone(),
        harness.leaf_policy.clone(),
    );
    let _ = tools.readiness().wait_for(|done| *done).await;
    let input = model_input(&harness);
    let captured = service.current_snapshot().await;
    *server.sheet_listing.lock().unwrap() = SheetListing::Unavailable;
    let held = tools.refresh().await.unwrap();
    assert!(held.failures.iter().any(|failure| failure.retry));
    assert!(paths(&held).contains(&SHEET.to_owned()));
    let code = r#"try { return await tools.chatgpt.google_sheets.create_spreadsheet({ title: "Q4" }); } catch (error) { return error.message; }"#;
    let refused = harness.run(code).await;
    assert!(
        refused.to_string().contains("Could not confirm"),
        "{refused}"
    );
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &captured, JIRA).await.unwrap();
    assert_eq!(server.plugin_tool_calls.lock().unwrap().len(), 1);

    for listing in [
        SheetListing::Removed,
        SheetListing::Reassigned,
        SheetListing::ChangedSchema,
        SheetListing::Disabled,
        SheetListing::Ambiguous,
    ] {
        *server.sheet_listing.lock().unwrap() = listing;
        let refused = call_listed(&service, &captured, SHEET).await.unwrap_err();
        assert!(refused.contains("no longer connected"), "{refused}");
        assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    }
    assert_eq!(model_input(&harness), input);
    *server.sheet_listing.lock().unwrap() = SheetListing::Connected;
    assert_eq!(harness.run(code).await["spreadsheetId"], "sheet_123");
    assert_eq!(
        server.gateway_tool_calls.lock().unwrap().as_slice(),
        &[("create_spreadsheet".to_owned(), json!({ "title": "Q4" }))]
    );
    assert_eq!(model_input(&harness), input);
    let _ = tools.stop().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_still_named_plugin_cannot_redirect_or_run_a_disabled_or_withdrawn_operation() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let original = server.plugin_mcp_url.lock().unwrap().clone();
    *server.plugin_mcp_url.lock().unwrap() = format!("{original}/new");
    let redirected = call_listed(&service, &captured, JIRA).await.unwrap_err();
    assert!(redirected.contains("no longer connected"), "{redirected}");
    *server.plugin_mcp_url.lock().unwrap() = original;
    for flag in [&server.jira_disabled, &server.jira_tool_removed] {
        *flag.lock().unwrap() = true;
        let refused = call_listed(&service, &captured, JIRA).await.unwrap_err();
        assert!(refused.contains("no longer connected"), "{refused}");
        *flag.lock().unwrap() = false;
    }
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &captured, JIRA).await.unwrap();
    assert_eq!(server.plugin_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn changing_account_while_dispatch_waits_for_successful_lists_sends_neither_call() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (sheet, allow_sheet) = server.gateway_reply.hold_next();
    let (jira, allow_jira) = server.plugin_reply.hold_next();
    let switch = async {
        wait_for_listing(sheet).await;
        wait_for_listing(jira).await;
        credential::Service::new(harness._policy.store.client())
            .update(
                "cred-chatgpt-1".into(),
                None,
                Some(secret("synthetic-token-9", "acct-synthetic-2")),
                3,
            )
            .await
            .unwrap();
        allow_sheet.send(()).unwrap();
        allow_jira.send(()).unwrap();
    };
    let (gateway, plugin, ()) = futures_util::future::join3(
        call_listed(&service, &captured, SHEET),
        call_listed(&service, &captured, JIRA),
        switch,
    )
    .await;
    for result in [gateway, plugin] {
        let refused = result.unwrap_err();
        assert!(refused.contains("profile changed"), "{refused}");
    }
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_late_positive_plugin_reply_cannot_override_a_newer_removal() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (started, release) = server.installed_reply.hold_next();
    let revoke = async {
        wait_for_listing(started).await;
        *server.jira_uninstalled.lock().unwrap() = true;
        let current = service.refresh().await.unwrap();
        assert!(!paths(&current).contains(&JIRA.to_owned()));
        release.send(()).unwrap();
    };
    let (result, ()) =
        futures_util::future::join(call_listed(&service, &captured, JIRA), revoke).await;
    let refused = result.unwrap_err();
    assert!(refused.contains("no longer connected"), "{refused}");
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &captured, SHEET).await.unwrap();
    assert_eq!(server.gateway_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_renewed_token_cannot_replay_a_tool_withdrawn_after_the_first_rejection() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    *server.reject_sheet_once.lock().unwrap() = true;
    let refused = call_listed(&service, &captured, SHEET).await.unwrap_err();
    assert!(refused.contains("no longer connected"), "{refused}");
    assert_eq!(
        server.listed_tokens.lock().unwrap().last().unwrap(),
        "synthetic-token-2"
    );
    assert_eq!(
        server
            .gateway_methods
            .lock()
            .unwrap()
            .iter()
            .filter(|method| *method == "tools/call")
            .count(),
        1
    );
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn an_older_successful_refresh_cannot_publish_over_a_later_removal() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (started, release) = server.installed_reply.hold_next();
    let newer = async {
        wait_for_listing(started).await;
        *server.jira_uninstalled.lock().unwrap() = true;
        let listed = service.refresh().await.unwrap();
        assert!(!paths(&listed).contains(&JIRA.to_owned()));
        release.send(()).unwrap();
    };
    let (late, ()) = futures_util::future::join(service.refresh(), newer).await;
    assert!(late.is_err());
    assert!(!paths(&service.current_snapshot().await).contains(&JIRA.to_owned()));
    *server.installed_down.lock().unwrap() = true;
    assert!(call_listed(&service, &captured, JIRA).await.is_err());
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_policy_denial_while_the_gateway_confirms_a_tool_prevents_dispatch() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (started, release) = server.gateway_reply.hold_next();
    let deny = async {
        wait_for_listing(started).await;
        std::fs::write(
            harness.root.join("project/ycoding.jsonc"),
            r#"{"account_connectors":{"chatgpt":{"enabled":true,"profile":"work","connectors":{"connector_sheets_1":"deny"}}}}"#,
        )
        .unwrap();
        release.send(()).unwrap();
    };
    let (result, ()) =
        futures_util::future::join(call_listed(&service, &captured, SHEET), deny).await;
    assert!(result.unwrap_err().contains("disabled by configuration"));
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &captured, JIRA).await.unwrap();
    assert_eq!(server.plugin_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn recreating_a_profile_for_another_account_cannot_reuse_a_captured_call() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let credentials = credential::Service::new(harness._policy.store.client());
    credentials
        .remove("cred-chatgpt-1".into(), 3)
        .await
        .unwrap();
    credentials
        .create(
            "cred-chatgpt-1".into(),
            "openai".into(),
            Some("work".into()),
            secret("synthetic-token-9", "acct-synthetic-2"),
            4,
        )
        .await
        .unwrap();
    let current = service.refresh().await.unwrap();
    for path in [SHEET, JIRA] {
        let refused = call_listed(&service, &captured, path).await.unwrap_err();
        assert!(refused.contains("profile changed"), "{refused}");
    }
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    call_listed(&service, &current, SHEET).await.unwrap();
    assert_eq!(server.gateway_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_gateway_grant_arriving_after_a_newer_refusal_cannot_send_the_older_call() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (started, release) = server.gateway_reply.hold_next();
    let newer = async {
        wait_for_listing(started).await;
        *server.sheet_listing.lock().unwrap() = SheetListing::Removed;
        let denied = call_listed(&service, &captured, SHEET).await.unwrap_err();
        assert!(denied.contains("no longer connected"), "{denied}");
        release.send(()).unwrap();
    };
    let (late, ()) =
        futures_util::future::join(call_listed(&service, &captured, SHEET), newer).await;
    assert!(late.unwrap_err().contains("Could not confirm"));
    assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
    *server.sheet_listing.lock().unwrap() = SheetListing::Connected;
    call_listed(&service, &captured, SHEET).await.unwrap();
    assert_eq!(server.gateway_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn uninstall_while_the_plugin_server_lists_tools_blocks_the_pending_call() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    let (started, release) = server.plugin_reply.hold_next();
    let uninstall = async {
        wait_for_listing(started).await;
        *server.jira_uninstalled.lock().unwrap() = true;
        release.send(()).unwrap();
    };
    let (late, ()) =
        futures_util::future::join(call_listed(&service, &captured, JIRA), uninstall).await;
    assert!(late.unwrap_err().contains("no longer connected"));
    assert!(server.plugin_tool_calls.lock().unwrap().is_empty());
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn a_tool_error_mentioning_401_is_not_an_authorization_retry() {
    let (base, server, mut server_task) = start_mock_chatgpt_server().await;
    let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
    let service = harness.service(base);
    let captured = service.refresh().await.unwrap();
    *server.tool_error.lock().unwrap() = true;
    let failed = call_listed(&service, &captured, SHEET).await.unwrap_err();
    assert!(failed.contains("row 401"), "{failed}");
    assert_eq!(server.gateway_tool_calls.lock().unwrap().len(), 1);
    service.close().await;
    server_task.abort();
    let _ = std::fs::remove_dir_all(&harness.root);
}

#[compio::test]
async fn an_expired_gateway_session_or_continuation_cannot_reuse_the_first_grant() {
    for replay in [Replay::SessionExpired, Replay::FurtherInput] {
        let (base, server, mut server_task) = start_mock_chatgpt_server().await;
        let harness = TestHarness::new(GATEWAY_AND_PLUGIN).await;
        let service = harness.service(base);
        let captured = service.refresh().await.unwrap();
        *server.replay.lock().unwrap() = Some(replay);
        assert!(call_listed(&service, &captured, SHEET).await.is_err());
        assert_eq!(
            server
                .gateway_methods
                .lock()
                .unwrap()
                .iter()
                .filter(|method| *method == "tools/call")
                .count(),
            1
        );
        assert!(server.gateway_tool_calls.lock().unwrap().is_empty());
        service.close().await;
        server_task.abort();
        let _ = std::fs::remove_dir_all(&harness.root);
    }
}
