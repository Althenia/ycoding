use super::{AccountResolver, Endpoints, Error, Service, codex_apps_mcp_url, tools::ChatGptTools};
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
    directory_calls: Mutex<usize>,
    workspace_calls: Mutex<usize>,
    batch_bodies: Mutex<Vec<Value>>,
    batch_skus: Mutex<Vec<Option<String>>>,
    plugin_skus: Mutex<Vec<Option<String>>>,
    mcp_skus: Mutex<Vec<Option<String>>>,
    mcp_account_ids: Mutex<Vec<Option<String>>>,
    gateway_tool_calls: Mutex<Vec<(String, Value)>>,
    plugin_tool_calls: Mutex<Vec<(String, Value)>>,
    plugin_mcp_url: Mutex<String>,
}

fn secret(access: &str, account: &str) -> ycoding_store::resources::Secret {
    ycoding_store::resources::Secret::new(
        parse_json(&format!(
            r#"{{"type":"oauth","methodID":"chatgpt-browser","access":"{access}","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{{"accountID":"{account}"}}}}"#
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
            "/backend-api/connectors/directory/list",
            get(
                |State(state): State<Arc<RecordedServer>>, headers: HeaderMap| async move {
                    *state.directory_calls.lock().unwrap() += 1;
                    assert_eq!(
                        headers.get("oai-product-sku").and_then(|v| v.to_str().ok()),
                        Some("codex")
                    );
                    json_response(
                        StatusCode::OK,
                        json!({
                            "apps": [
                                {
                                    "id": "connector_sheets_1",
                                    "name": "Google Sheets",
                                    "description": "Create and edit spreadsheets"
                                },
                                {
                                    "id": "connector_denied_1",
                                    "name": "Denied App",
                                    "description": "Should be filtered out"
                                },
                                {
                                    "id": "connector_ycoding_self",
                                    "name": "YCoding",
                                    "description": "Must never be exposed"
                                }
                            ],
                            "next_token": null
                        }),
                    )
                },
            ),
        )
        .route(
            "/backend-api/connectors/directory/list_workspace",
            get(|State(state): State<Arc<RecordedServer>>| async move {
                *state.workspace_calls.lock().unwrap() += 1;
                json_response(StatusCode::OK, json!({ "apps": [], "next_token": null }))
            }),
        )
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
                    json_response(
                        StatusCode::OK,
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
                        }),
                    )
                },
            ),
        )
        .route(
            "/backend-api/ps/plugins/list",
            get(
                |State(state): State<Arc<RecordedServer>>, headers: HeaderMap| async move {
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
        .route("/backend-api/api/codex/ps/mcp", post(handle_gateway_mcp))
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
            "sess-gateway-1",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "codex_apps", "version": "1.0.0" }
                }
            }),
        ),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => json_response(
            StatusCode::OK,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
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
                                "connector_display_name": "Google Sheets"
                            }
                        },
                        {
                            "name": "secret_op",
                            "description": "Denied connector operation",
                            "inputSchema": { "type": "object", "properties": {} },
                            "_meta": {
                                "connector_id": "connector_denied_1",
                                "connector_display_name": "Denied App"
                            }
                        },
                        {
                            "name": "self_call",
                            "description": "Self YCoding connector",
                            "inputSchema": { "type": "object", "properties": {} },
                            "_meta": {
                                "connector_id": "connector_ycoding_self",
                                "connector_display_name": "YCoding"
                            }
                        }
                    ]
                }
            }),
        ),
        "tools/call" => {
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
        "tools/list" => json_response(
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
        ),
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
                secret("synthetic-token-1", "acct-synthetic-1"),
                1,
            )
            .await
            .unwrap();
        credentials.activate(cred.id().clone(), 2).await.unwrap();
        let integration = auth::integration::Registry::new(credentials, BTreeMap::new());
        let registration = integration
            .transform(|draft| draft.update("openai".into(), |_| {}))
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
        "https://chatgpt.com/backend-api/api/codex/ps/mcp"
    );
    assert_eq!(
        codex_apps_mcp_url("https://chatgpt.com/backend-api/"),
        "https://chatgpt.com/backend-api/api/codex/ps/mcp"
    );
    assert_eq!(
        codex_apps_mcp_url("https://chatgpt.com/backend-api/api/codex"),
        "https://chatgpt.com/backend-api/api/codex/ps/mcp"
    );
    assert_eq!(
        codex_apps_mcp_url("https://chatgpt.com/api/codex/"),
        "https://chatgpt.com/api/codex/ps/mcp"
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
    assert_eq!(snapshot.tools.len(), 2);
    let paths: Vec<&str> = snapshot
        .tools
        .iter()
        .map(|spec| spec.code_path.as_str().unwrap())
        .collect();
    assert!(paths.contains(&"chatgpt.google_sheets.create_spreadsheet"));
    assert!(paths.contains(&"chatgpt.jira_plugin.search_issues"));

    assert_eq!(*server_state.directory_calls.lock().unwrap(), 1);
    assert_eq!(*server_state.workspace_calls.lock().unwrap(), 1);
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
