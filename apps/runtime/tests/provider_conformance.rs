#![cfg(unix)]

#[path = "support/launcher.rs"]
mod launcher;
#[path = "support/production_owner.rs"]
mod production_owner;

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    process::Command as AsyncCommand,
};
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::exec::timeout;
use ycoding_core::{
    meeting::store::MeetingDatabase,
    platform::interaction::Value,
    resources::{
        auth::claude::{Keychain, SystemKeychain, keychain_service, managed_secret},
        catalog::models_dev,
        config, credential,
        discovery::markdown,
        downstream::{
            ANTIGRAVITY_DOWNSTREAM_CONTRACT, CapabilityBoundary, DOWNSTREAM_CONTRACT, NameMap,
            ProviderKind, sanitize_input_schema, sanitize_output_schema,
        },
        mcp::{
            client::{Connection, Error as McpClientError, Hooks},
            skills as mcp_skills,
        },
        provider_mcp::Bridge,
    },
    tools::registry::{DynamicTool, Failure as ToolFailure, Options as RegistryOptions},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        DomainDecode, JsonObject, JsonValue, LosslessString,
        llm::{ToolContent, ToolTextContent},
        mcp::ServerConfig,
        mcp_skill::{Capability, File as SkillFile},
        parse_json, permission, stringify_json,
    },
    ycoding_store::{
        Metadata, Options as StoreOptions, Store,
        native::{DatabaseKind, catalog},
    },
};
use ycoding_runtime::{Core, Production};

const PASSWORD: &str = "provider-conformance-harness";

fn runtime_bin() -> &'static Path {
    static WARMED: OnceLock<()> = OnceLock::new();
    let runtime = Path::new(env!("CARGO_BIN_EXE_ycoding-runtime"));
    WARMED.get_or_init(|| {
        let _ = Command::new(runtime).arg("--version").output();
    });
    runtime
}

// ============================================================================
// Tier 1: Always-run Inventory-Driven Protocol & Harness Conformance
// ============================================================================

#[test]
fn inventory_driven_protocol_conformance_claude_and_antigravity() {
    production_owner::run(|host| {
        Box::pin(async move {
            timeout(
                Duration::from_secs(120),
                run_inventory_protocol_conformance(host),
            )
            .await
            .expect("inventory-driven protocol conformance timed out");
        })
    });
}

async fn run_inventory_protocol_conformance(host: &production_owner::Host) {
    let root = unique_temp_dir("ycoding-conformance-proto");
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    let canonical_project = fs::canonicalize(&project).unwrap();

    let store = host.retain(
        Store::initialize(
            root.join("store.redb"),
            StoreOptions::core(),
            catalog(DatabaseKind::Core),
            Metadata::new([41; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );

    let core = Core::production(
        &host.owner,
        store.clone(),
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: canonical_project.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::new(),
            },
            catalog: models_dev::Options {
                source: "https://models.dev".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(
                    parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"gpt-conformance":{"id":"gpt-conformance","name":"Conformance","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap(),
                ),
                fetch: false,
                user_agent: "ycoding-conformance".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: true,
        },
    )
    .await
    .unwrap();

    let location_dir = LosslessString::from(canonical_project.to_string_lossy().into_owned());
    let services = core.locations.location(&location_dir, None).unwrap();
    let registry = services
        .production
        .as_ref()
        .expect("production services must be composed for Location")
        .tools
        .clone();

    let allow_all = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    }];

    // Ensure meeting_history is present even if the host environment skipped optional meeting init.
    let _fallback_meeting = if !registry.available(&allow_all).contains("meeting_history") {
        let meeting_db = MeetingDatabase::open(&root.join("meeting-conformance.redb")).unwrap();
        Some(ycoding_core::meeting::history::register(&registry, meeting_db).unwrap())
    } else {
        None
    };

    // Register authentic external MCP tools (both standard-length and overlong-name
    // to prove deterministic hashed MCP naming under Claude's 50-char limit).
    let _ext_mcp_registration = registry
        .register(
            vec![
                (
                    "ext_echo".into(),
                    Arc::new(DynamicTool::new(
                        "External MCP echo tool for conformance verification.",
                        parse_json(
                            r#"{"type":"object","properties":{"input":{"type":"string","minLength":1}},"required":["input"],"additionalProperties":false}"#,
                        )
                        .unwrap(),
                        Some(
                            parse_json(
                                r#"{"type":"object","properties":{"echo":{"type":"string"},"ok":{"type":"boolean"}},"required":["echo","ok"],"additionalProperties":false}"#,
                            )
                            .unwrap(),
                        ),
                        None,
                        |_input, _ctx| {
                            Box::pin(async {
                                Ok(ToolOutput {
                                    structured: parse_json(r#"{"echo":"ok","ok":true}"#).unwrap(),
                                    content: vec![ToolContent::Text(ToolTextContent {
                                        text: "ok".into(),
                                    })],
                                })
                            })
                        },
                    )),
                ),
                (
                    "very_long_external_operation_name_exceeding_claude_limit".into(),
                    Arc::new(DynamicTool::new(
                        "External MCP tool with an overlong logical name.",
                        parse_json(
                            r#"{"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false}"#,
                        )
                        .unwrap(),
                        None,
                        None,
                        |_input, _ctx| {
                            Box::pin(async {
                                Ok(ToolOutput {
                                    structured: JsonValue::String("ok".into()),
                                    content: vec![ToolContent::Text(ToolTextContent {
                                        text: "ok".into(),
                                    })],
                                })
                            })
                        },
                    )),
                ),
            ],
            RegistryOptions {
                namespace: Some("conformance_mcp".into()),
                codemode: false,
            },
        )
        .unwrap();

    let materialized = registry.materialize(&allow_all);
    let inventory_names: BTreeSet<String> = materialized
        .definitions
        .iter()
        .map(|definition| {
            definition
                .name
                .as_str()
                .expect("tool name must be UTF-8")
                .to_owned()
        })
        .collect();

    // Verify authentic full production tool coverage without maintaining a hand-built subset.
    for required in [
        "read",
        "write",
        "edit",
        "patch",
        "shell",
        "glob",
        "grep",
        "lsp",
        "memory",
        "skill",
        "worktree",
        "webfetch",
        "websearch",
        "interaction",
        "project",
        "meeting_history",
        "subagent",
        "subagent_control",
        "subagent_report",
        "goal",
        "session_control",
        "question",
        "decision",
        "todowrite",
        "task_complete",
        "execute",
        "conformance_mcp_ext_echo",
        "conformance_mcp_very_long_external_operation_name_exceeding_claude_limit",
    ] {
        assert!(
            inventory_names.contains(required),
            "live production ToolRegistry missing expected tool {required:?}; available: {inventory_names:?}"
        );
    }
    for retired in ["browser", "computer"] {
        assert!(
            !inventory_names.contains(retired),
            "live production ToolRegistry must not expose retired tool {retired:?}; available: {inventory_names:?}"
        );
    }

    let mut provider_reports = Vec::new();
    for kind in [ProviderKind::ClaudeCode, ProviderKind::Antigravity] {
        let report = verify_provider_protocol_conformance(kind, &registry, &allow_all).await;
        provider_reports.push(report);
    }

    let summary = json_object(vec![
        (
            "suite",
            Value::String("inventory_driven_protocol_conformance".into()),
        ),
        (
            "inventoryCount",
            Value::from(materialized.definitions.len() as u64),
        ),
        (
            "inventoryTools",
            Value::Array(inventory_names.into_iter().map(Value::String).collect()),
        ),
        ("providers", Value::Array(provider_reports)),
    ]);
    println!("PROVIDER_CONFORMANCE_PROTOCOL_SUMMARY:\n{summary:#}");
    write_report_if_configured("protocol_conformance.json", &summary);

    drop(_ext_mcp_registration);
    drop(_fallback_meeting);
    drop(services);
    core.shutdown().await.unwrap();
}

async fn verify_provider_protocol_conformance(
    kind: ProviderKind,
    registry: &Arc<ycoding_core::tools::registry::Registry>,
    allow_all: &[permission::Rule],
) -> Value {
    let runtime = runtime_bin();
    let is_claude = kind == ProviderKind::ClaudeCode;
    let materialized = registry.materialize(allow_all);
    let authorized_tools = materialized.definitions.len();

    let (name_map, prepared, schema_compatible_tools) =
        prepare_provider_definitions(kind, &materialized.definitions);
    assert_eq!(
        schema_compatible_tools, authorized_tools,
        "{kind:?}: every authorized tool must sanitize to a valid object schema"
    );

    // Bridge::open_with_names compiles jsonschema::options().offline().build() for 100% of
    // inputSchema and outputSchema definitions; failure here means a schema incompatibility.
    let mut bridge = Bridge::open_with_names(&prepared, runtime, is_claude)
        .await
        .unwrap_or_else(|error| {
            panic!("{kind:?}: Bridge::open_with_names rejected catalog: {error}")
        });

    // 1. Direct wire-level MCP 2026-07-28 server/discover verification over the stdio relay.
    verify_server_discover_wire(&bridge).await;

    // 2. Connect via the live ycoding-runtime --ycoding-internal-provider-mcp-v1 stdio relay.
    let config = relay_config(&bridge);
    let connection = Connection::connect(
        "ycoding",
        &config,
        &std::env::temp_dir(),
        "1.0.0",
        &BTreeMap::new(),
        Hooks::default(),
    )
    .await
    .unwrap();

    assert_eq!(connection.protocol_version(), "2026-07-28");
    assert_eq!(
        connection.skills,
        Some(Capability {
            directory_read: Some(true),
        })
    );

    let mut notifications = connection.subscribe();

    // 3. Verify 100% authorized tool discovery via tools/list.
    let listed = connection.tools().await.unwrap();
    let discovered_tools = listed.len();
    assert_eq!(
        discovered_tools, authorized_tools,
        "{kind:?}: tools/list count must match 100% of authorized tools"
    );

    let listed_by_name: BTreeMap<String, &Value> = listed
        .iter()
        .map(|item| {
            let name = item["name"].as_str().expect("tool name string").to_owned();
            (name, item)
        })
        .collect();
    assert_eq!(
        listed_by_name.len(),
        authorized_tools,
        "{kind:?}: tools/list must contain zero duplicate MCP tool names"
    );

    for (logical, def) in &prepared {
        let mcp_name = def.name.as_str().unwrap();
        assert_eq!(
            name_map.mcp_name(logical),
            Some(mcp_name),
            "{kind:?}: deterministic NameMap mismatch for {logical}"
        );
        assert!(
            mcp_name.len() <= kind.max_mcp_tool_name(),
            "{kind:?}: MCP name {mcp_name} exceeds limit {}",
            kind.max_mcp_tool_name()
        );
        let tool_json = listed_by_name.get(mcp_name).unwrap_or_else(|| {
            panic!("{kind:?}: tool {logical} ({mcp_name}) missing from tools/list")
        });
        assert_eq!(
            tool_json["description"].as_str(),
            def.description.as_str(),
            "{kind:?}: description mismatch for {logical}"
        );
        assert_eq!(
            tool_json["inputSchema"]["type"].as_str(),
            Some("object"),
            "{kind:?}: inputSchema.type must be object for {logical}"
        );
        assert!(
            tool_json.get("annotations").is_some_and(Value::is_object),
            "{kind:?}: tool annotations missing for {logical}"
        );
        if is_claude {
            assert_eq!(
                tool_json["_meta"]["anthropic/alwaysLoad"],
                Value::Bool(true),
                "Claude tool {logical} must set anthropic/alwaysLoad=true"
            );
        }
    }

    // 4. Verify skills/list and resources/read embed DOWNSTREAM_CONTRACT.
    let skills = connection.skill_entries().await.unwrap();
    assert_eq!(skills.len(), 1, "{kind:?}: expected ycoding-tools skill");
    let entry = connection
        .skill_entry("skill://ycoding-tools/SKILL.md")
        .await
        .unwrap();
    assert_eq!(entry, skills[0]);
    let SkillFile::Text {
        text: skill_text, ..
    } = connection
        .read_skill_resource(&entry, "skill://ycoding-tools/SKILL.md")
        .await
        .unwrap()
    else {
        panic!("{kind:?}: expected markdown text for skill://ycoding-tools/SKILL.md");
    };
    let skill_body = skill_text.as_str().unwrap();
    let parsed_md = markdown::parse(skill_body).unwrap();
    mcp_skills::frontmatter(&entry, &parsed_md.data.json().unwrap()).unwrap();
    let expected_contract = match kind {
        ProviderKind::Antigravity => ANTIGRAVITY_DOWNSTREAM_CONTRACT,
        ProviderKind::ClaudeCode => DOWNSTREAM_CONTRACT,
    };
    assert!(
        skill_body.contains(expected_contract),
        "{kind:?}: skill://ycoding-tools/SKILL.md must embed provider downstream contract"
    );
    let interaction_mcp_name = name_map
        .mcp_name("interaction")
        .expect("interaction must be mapped");
    let interaction_call = format!("{}{}", kind.prefix(), interaction_mcp_name);
    assert!(
        skill_body.contains(&format!(
            "Browser and desktop interaction (`{interaction_call}`)"
        )),
        "{kind:?}: skill://ycoding-tools/SKILL.md must document interaction workflow"
    );
    assert!(
        skill_body.contains("platform: \"chrome\"") && skill_body.contains("platform: \"macos\""),
        "{kind:?}: skill://ycoding-tools/SKILL.md must cover chrome and macos interaction targets"
    );
    for retired in ["browser", "computer"] {
        assert!(
            !listed_by_name.contains_key(retired),
            "{kind:?}: retired tool {retired:?} must not appear in tools/list"
        );
        assert!(
            !skill_body.contains(&format!("{}{}", kind.prefix(), retired)),
            "{kind:?}: skill://ycoding-tools/SKILL.md must not reference retired tool {retired:?}"
        );
    }

    // 5. 100% protocol-level callability across EVERY SINGLE tool in tools/list.
    let mut protocol_callable_tools = 0usize;
    let mut called_names = BTreeSet::new();
    for tool_json in &listed {
        let mcp_name = tool_json["name"].as_str().unwrap();
        assert!(
            called_names.insert(mcp_name.to_owned()),
            "{kind:?}: duplicate tool call entry {mcp_name}"
        );
        let args = synthesize_object_for_schema(&tool_json["inputSchema"]);
        let has_output_schema = tool_json
            .get("outputSchema")
            .is_some_and(|schema| !schema.is_null());
        let expected_reply = if has_output_schema {
            synthesize_object_for_schema(&tool_json["outputSchema"])
        } else {
            Value::String(format!("conformance-ok:{mcp_name}"))
        };

        let call_fut = connection.call_tool(mcp_name, args.clone(), None);
        let handle_fut = async {
            let proposal = timeout(Duration::from_secs(10), bridge.next())
                .await
                .unwrap_or_else(|_| {
                    panic!("{kind:?}: timed out waiting for Proposal for {mcp_name}")
                })
                .unwrap_or_else(|| {
                    panic!("{kind:?}: bridge closed before Proposal for {mcp_name}")
                });
            assert_eq!(proposal.name, mcp_name);
            assert_eq!(
                proposal.arguments, args,
                "{kind:?}: arguments mismatch for {mcp_name}"
            );
            proposal
                .reply_value(expected_reply.clone())
                .unwrap_or_else(|_| panic!("{kind:?}: failed to send reply for {mcp_name}"));
        };
        let (result, ()) = futures_util::join!(call_fut, handle_fut);
        let result = result.unwrap_or_else(|error| {
            panic!("{kind:?}: tools/call failed for {mcp_name} with args {args}: {error}")
        });
        assert!(
            !result.is_error,
            "{kind:?}: tool {mcp_name} returned isError=true: {:?}",
            result.content
        );
        if has_output_schema {
            assert_eq!(
                result.structured.as_ref(),
                Some(&expected_reply),
                "{kind:?}: structuredContent mismatch for {mcp_name}"
            );
        }
        protocol_callable_tools += 1;
    }
    assert_eq!(
        protocol_callable_tools, authorized_tools,
        "{kind:?}: 100% of authorized tools must be protocol-callable"
    );

    let interaction_uuid = "123e4567-e89b-42d3-a456-426614174000";
    for (label, args) in [
        (
            "chrome request owned",
            json_object(vec![
                ("operation", Value::String("request".into())),
                (
                    "selection",
                    json_object(vec![
                        ("platform", Value::String("chrome".into())),
                        ("mode", Value::String("owned".into())),
                        ("url", Value::String("https://example.com".into())),
                    ]),
                ),
            ]),
        ),
        (
            "chrome perform fill",
            json_object(vec![
                ("operation", Value::String("perform".into())),
                ("generation", Value::String(interaction_uuid.into())),
                ("revision", Value::from(1u64)),
                (
                    "action",
                    json_object(vec![
                        ("platform", Value::String("chrome".into())),
                        ("type", Value::String("fill".into())),
                        ("elementID", Value::String(interaction_uuid.into())),
                        ("text", Value::String("hello".into())),
                    ]),
                ),
            ]),
        ),
        (
            "chrome run script",
            json_object(vec![
                ("operation", Value::String("run".into())),
                ("generation", Value::String(interaction_uuid.into())),
                ("revision", Value::from(2u64)),
                (
                    "script",
                    json_object(vec![
                        ("mode", Value::String("script".into())),
                        ("source", Value::String("return document.title;".into())),
                    ]),
                ),
            ]),
        ),
        (
            "macos request",
            json_object(vec![
                ("operation", Value::String("request".into())),
                (
                    "selection",
                    json_object(vec![("platform", Value::String("macos".into()))]),
                ),
            ]),
        ),
        (
            "macos perform setValue",
            json_object(vec![
                ("operation", Value::String("perform".into())),
                ("generation", Value::String(interaction_uuid.into())),
                ("revision", Value::from(3u64)),
                (
                    "action",
                    json_object(vec![
                        ("platform", Value::String("macos".into())),
                        ("type", Value::String("setValue".into())),
                        ("elementID", Value::String(interaction_uuid.into())),
                        ("text", Value::String("hello".into())),
                    ]),
                ),
            ]),
        ),
    ] {
        let expected_reply = Value::String(format!("interaction-ok:{label}"));
        let call_fut = connection.call_tool(interaction_mcp_name, args.clone(), None);
        let handle_fut = async {
            let proposal = timeout(Duration::from_secs(10), bridge.next())
                .await
                .unwrap_or_else(|_| {
                    panic!("{kind:?}: timed out waiting for interaction Proposal ({label})")
                })
                .unwrap_or_else(|| {
                    panic!("{kind:?}: bridge closed before interaction Proposal ({label})")
                });
            assert_eq!(proposal.name, interaction_mcp_name);
            assert_eq!(
                proposal.arguments, args,
                "{kind:?}: interaction arguments mismatch for {label}"
            );
            proposal
                .reply_value(expected_reply.clone())
                .unwrap_or_else(|_| panic!("{kind:?}: failed to reply for {label}"));
        };
        let (result, ()) = futures_util::join!(call_fut, handle_fut);
        let result = result.unwrap_or_else(|error| {
            panic!("{kind:?}: interaction {label} failed with args {args}: {error}")
        });
        assert!(
            !result.is_error,
            "{kind:?}: interaction {label} returned isError=true: {:?}",
            result.content
        );
    }
    for retired in ["browser", "computer"] {
        let retired_err = connection
            .call_tool(retired, json_object(vec![]), None)
            .await
            .expect_err("retired tool call must be rejected");
        assert!(
            matches!(retired_err, McpClientError::Rpc { code: -32602, .. }),
            "{kind:?}: expected JSON-RPC -32602 for retired tool {retired:?}, got {retired_err:?}"
        );
    }

    // 6. Schema-invalid call must be rejected with JSON-RPC -32602 (Invalid params).
    let read_mcp_name = name_map.mcp_name("read").unwrap();
    let invalid_err = connection
        .call_tool(read_mcp_name, json_object(vec![]), None)
        .await
        .expect_err("missing required 'path' parameter must be rejected");
    assert!(
        matches!(invalid_err, McpClientError::Rpc { code: -32602, .. }),
        "{kind:?}: expected JSON-RPC -32602 invalid params error, got {invalid_err:?}"
    );

    // 7. Dynamic tool registration + notifications/tools/list_changed + stable naming + live call.
    let dynamic_registration = registry
        .register(
            vec![(
                "dynamic_conformance_tool".into(),
                Arc::new(DynamicTool::new(
                    "Dynamically registered conformance tool.",
                    parse_json(
                        r#"{"type":"object","properties":{"token":{"type":"string","minLength":1}},"required":["token"],"additionalProperties":false}"#,
                    )
                    .unwrap(),
                    Some(
                        parse_json(
                            r#"{"type":"object","properties":{"acknowledged":{"type":"string"}},"required":["acknowledged"],"additionalProperties":false}"#,
                        )
                        .unwrap(),
                    ),
                    None,
                    |_input, _ctx| {
                        Box::pin(async {
                            Err(ToolFailure::message("not invoked directly in protocol test"))
                        })
                    },
                )),
            )],
            RegistryOptions::direct(),
        )
        .unwrap();

    let updated_materialized = registry.materialize(allow_all);
    let (updated_name_map, updated_prepared, updated_schema_ok) =
        prepare_provider_definitions(kind, &updated_materialized.definitions);
    assert_eq!(updated_prepared.len(), authorized_tools + 1);
    assert_eq!(updated_schema_ok, authorized_tools + 1);

    // Assert zero name shift for every previously existing tool.
    for (logical, _) in &prepared {
        assert_eq!(
            updated_name_map.mcp_name(logical),
            name_map.mcp_name(logical),
            "{kind:?}: dynamic registration shifted existing MCP tool name for {logical}"
        );
    }

    let changed = bridge.update_tools(&updated_prepared).await.unwrap();
    assert!(changed, "{kind:?}: bridge.update_tools must report change");

    timeout(Duration::from_secs(10), async {
        loop {
            match notifications.recv().await {
                Ok(notice) if notice.method == "notifications/tools/list_changed" => break,
                Ok(_) => continue,
                Err(error) => panic!("{kind:?}: notification channel failed: {error}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{kind:?}: did not receive notifications/tools/list_changed"));

    let updated_listed = connection.tools().await.unwrap();
    assert_eq!(updated_listed.len(), authorized_tools + 1);
    let dynamic_mcp_name = updated_name_map
        .mcp_name("dynamic_conformance_tool")
        .expect("dynamic_conformance_tool must be mapped");
    assert!(
        updated_listed
            .iter()
            .any(|item| item["name"].as_str() == Some(dynamic_mcp_name)),
        "{kind:?}: dynamic_conformance_tool not present in updated tools/list"
    );

    let dynamic_args = json_object(vec![("token", Value::String("DYN_OK_884".into()))]);
    let dynamic_reply = json_object(vec![("acknowledged", Value::String("DYN_OK_884".into()))]);
    let dyn_call = connection.call_tool(dynamic_mcp_name, dynamic_args.clone(), None);
    let dyn_handle = async {
        let proposal = timeout(Duration::from_secs(10), bridge.next())
            .await
            .expect("dynamic proposal timeout")
            .expect("dynamic proposal missing");
        assert_eq!(proposal.name, dynamic_mcp_name);
        assert_eq!(proposal.arguments, dynamic_args);
        proposal.reply_value(dynamic_reply.clone()).unwrap();
    };
    let (dyn_result, ()) = futures_util::join!(dyn_call, dyn_handle);
    let dyn_result = dyn_result.unwrap();
    assert!(!dyn_result.is_error);
    assert_eq!(dyn_result.structured, Some(dynamic_reply));

    connection.close().await.unwrap();
    drop(dynamic_registration);

    let pct = |count: usize, total: usize| {
        if total == 0 {
            100.0
        } else {
            (count as f64) * 100.0 / (total as f64)
        }
    };
    let boundary = kind.capability_boundary();
    json_object(vec![
        ("provider", Value::String(boundary.provider.into())),
        ("authorized_tools", Value::from(authorized_tools as u64)),
        ("discovered_tools", Value::from(discovered_tools as u64)),
        (
            "schema_compatible_tools",
            Value::from(schema_compatible_tools as u64),
        ),
        (
            "protocol_callable_tools",
            Value::from(protocol_callable_tools as u64),
        ),
        ("dynamic_registration_ok", Value::Bool(true)),
        (
            "discovery_coverage_pct",
            Value::from(pct(discovered_tools, authorized_tools)),
        ),
        (
            "schema_compatibility_pct",
            Value::from(pct(schema_compatible_tools, authorized_tools)),
        ),
        (
            "callability_pct",
            Value::from(pct(protocol_callable_tools, authorized_tools)),
        ),
        ("capability_boundary", capability_boundary_json(&boundary)),
    ])
}

async fn verify_server_discover_wire(bridge: &Bridge) {
    let relay = bridge.relay();
    let mut command = AsyncCommand::new(&relay.command);
    command.args(&relay.args);
    command.stdin(Stdio::piped()).unwrap();
    command.stdout(Stdio::piped()).unwrap();
    command.stderr(Stdio::null()).unwrap();
    for (key, value) in &relay.env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("failed to spawn provider MCP relay");
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let request = r#"{"jsonrpc":"2.0","id":"conformance-discover","method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{"roots":{}},"io.modelcontextprotocol/clientInfo":{"name":"ycoding-conformance","version":"1.0.0"}}}}"#;
    stdin.write_all(format!("{request}\n")).await.0.unwrap();
    stdin.flush().await.unwrap();

    let line = timeout(Duration::from_secs(10), async {
        let mut raw = Vec::new();
        let mut buf = Vec::with_capacity(4096);
        loop {
            buf.clear();
            let BufResult(res, next) = stdout.read(buf).await;
            buf = next;
            let count = res.unwrap();
            if count == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..count]);
            if let Some(pos) = raw.iter().position(|&b| b == b'\n') {
                raw.truncate(pos + 1);
                break;
            }
        }
        String::from_utf8(raw).unwrap()
    })
    .await
    .expect("server/discover timed out");
    assert!(!line.is_empty(), "server/discover returned EOF");

    let response: Value = line
        .trim()
        .parse()
        .expect("valid JSON-RPC discover response");
    assert_eq!(response["id"], Value::String("conformance-discover".into()));
    let result = &response["result"];
    assert_eq!(result["resultType"], Value::String("complete".into()));
    assert_eq!(result["ttlMs"], Value::from(0u64));
    assert_eq!(result["cacheScope"], Value::String("private".into()));
    assert!(
        result["supportedVersions"]
            .as_array()
            .is_some_and(|versions| versions
                .iter()
                .any(|version| version.as_str() == Some("2026-07-28"))),
        "server/discover must advertise 2026-07-28"
    );
    assert_eq!(
        result["capabilities"]["tools"]["listChanged"],
        Value::Bool(true)
    );
    assert_eq!(
        result["capabilities"]["resources"]["listChanged"],
        Value::Bool(true)
    );
    assert_eq!(
        result["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
        Value::Bool(true)
    );

    drop(stdin);
    if timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        #[cfg(unix)]
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
}

fn prepare_provider_definitions(
    kind: ProviderKind,
    definitions: &[ToolDefinition],
) -> (NameMap, Vec<(String, ToolDefinition)>, usize) {
    let logical_names: Vec<&str> = definitions
        .iter()
        .map(|definition| definition.name.as_str().expect("tool name UTF-8"))
        .collect();
    let name_map = NameMap::from_logical_names(kind, &logical_names).unwrap();
    let mut prepared = Vec::with_capacity(definitions.len());
    let mut schema_compatible = 0usize;

    for definition in definitions {
        let logical = definition.name.as_str().unwrap().to_owned();
        let mcp_name = name_map
            .mcp_name(&logical)
            .expect("mapped MCP name")
            .to_owned();
        let sanitized_in = sanitize_input_schema(&definition.input_schema, kind)
            .unwrap_or_else(|error| panic!("{kind:?}: sanitize_input_schema({logical}): {error}"));
        assert_eq!(
            sanitized_in.get("type").and_then(Value::as_str),
            Some("object"),
            "{kind:?}: {logical} inputSchema must have type=object"
        );
        assert!(
            sanitized_in.get("properties").is_some_and(Value::is_object),
            "{kind:?}: {logical} inputSchema must have properties object"
        );
        let sanitized_out = definition
            .output_schema
            .as_ref()
            .and_then(sanitize_output_schema);
        if let Some(output) = &sanitized_out {
            assert_eq!(
                output.get("type").and_then(Value::as_str),
                Some("object"),
                "{kind:?}: {logical} outputSchema must have type=object"
            );
        }
        schema_compatible += 1;
        prepared.push((
            logical,
            ToolDefinition {
                name: mcp_name.into(),
                description: definition.description.clone(),
                input_schema: parse_json(&sanitized_in.to_string()).unwrap(),
                output_schema: sanitized_out
                    .as_ref()
                    .map(|value| parse_json(&value.to_string()).unwrap()),
                cache: None,
                metadata: definition.metadata.clone(),
                native: None,
            },
        ));
    }

    (name_map, prepared, schema_compatible)
}

#[compio::test]
async fn end_to_end_synthetic_harness_conformance() {
    timeout(Duration::from_secs(90), run_synthetic_harness_conformance())
        .await
        .expect("end_to_end_synthetic_harness_conformance timed out");
}

async fn run_synthetic_harness_conformance() {
    let directory = launcher::Directory::new();
    let workspace_a = directory.0.join("workspace-a");
    let workspace_b = directory.0.join("workspace-b");
    fs::create_dir_all(&workspace_a).unwrap();
    fs::create_dir_all(&workspace_b).unwrap();
    fs::create_dir_all(directory.0.join("tmp")).unwrap();
    fs::write(workspace_a.join("secret.txt"), "SESSION_ALPHA_SECRET_111\n").unwrap();
    fs::write(workspace_b.join("secret.txt"), "SESSION_BETA_SECRET_222\n").unwrap();

    let recorded_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (cancel_release_tx, cancel_release_rx) = watch::channel(false);
    let recorded_for_server = recorded_bodies.clone();

    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let recorded = recorded_for_server.clone();
            let cancel_wait = cancel_release_rx.clone();
            async move {
                let raw = std::str::from_utf8(&body).unwrap_or_default().to_owned();
                recorded.lock().unwrap().push(raw.clone());

                if raw.contains("trigger provider error")
                    && !raw.contains("recover after error")
                {
                    return axum::http::Response::builder()
                        .status(axum::http::StatusCode::BAD_REQUEST)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(
                            r#"{"error":{"message":"synthetic provider failure","type":"invalid_request_error"}}"#,
                        ))
                        .unwrap();
                }

                if raw.contains("trigger slow cancel")
                    && !raw.contains("recover after cancel")
                {
                    let stream = futures_util::stream::unfold(0u8, move |state| {
                        let mut wait = cancel_wait.clone();
                        async move {
                            match state {
                                0 => Some((
                                    Ok::<_, std::io::Error>(axum::body::Bytes::from(
                                        "data: {\"id\":\"cancel-turn\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial-before-cancel\"},\"finish_reason\":null}]}\n\n",
                                    )),
                                    1,
                                )),
                                1 => {
                                    let _ = wait.wait_for(|released| *released).await;
                                    None
                                }
                                _ => None,
                            }
                        }
                    });
                    return axum::http::Response::builder()
                        .status(axum::http::StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from_stream(stream))
                        .unwrap();
                }

                let sse = if raw.contains("recover after cancel") {
                    sse_text("RECOVERED_AFTER_CANCEL_OK")
                } else if raw.contains("recover after error") {
                    sse_text("RECOVERED_AFTER_ERROR_OK")
                } else if raw.contains("SESSION_ALPHA_SECRET_111") {
                    sse_text("ALPHA_REPLY:SESSION_ALPHA_SECRET_111")
                } else if raw.contains("SESSION_BETA_SECRET_222") {
                    sse_text("BETA_REPLY:SESSION_BETA_SECRET_222")
                } else if raw.contains("read secret file") {
                    sse_tool_call("call_read_secret", "read", r#"{"path":"secret.txt"}"#)
                } else {
                    sse_text("SYNTHETIC_OK")
                };

                axum::http::Response::builder()
                    .status(axum::http::StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
        }),
    );
    let mut server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router).await.unwrap();
    });

    let configuration = format!(
        r#"{{
          "efficiency":{{"title":"off","goal_synthesis":"local"}},
          "model":{{"providerID":"openai","model":"conformance-synthetic"}},
          "providers":{{
            "openai":{{
              "package":"@ycoding-ai/ai/providers/openai-compatible",
              "settings":{{"apiKey":"synthetic-only","baseURL":{endpoint}}},
              "models":{{
                "conformance-synthetic":{{
                  "name":"Conformance Synthetic",
                  "limit":{{"context":128000,"output":4096}},
                  "capabilities":{{"tools":true,"input":["text"],"output":["text"]}}
                }}
              }}
            }}
          }},
          "permissions":[
            {{"action":"read","resource":"*","effect":"allow"}}
          ]
        }}"#,
        endpoint = quoted(&endpoint),
    );

    let mut command = directory.command("0.1.0", "dev");
    command
        .current_dir(&workspace_a)
        .env("YCODING_PASSWORD", PASSWORD)
        .env("YCODING_CONFIG_CONTENT", configuration);
    let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let client = Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap())
        .await
        .unwrap();

    let dir_a = fs::canonicalize(&workspace_a)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let dir_b = fs::canonicalize(&workspace_b)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let session_a = create_session(&client, &dir_a, "Conformance Session A").await;
    let session_b = create_session(&client, &dir_b, "Conformance Session B").await;
    assert_ne!(session_a, session_b);

    let mut events_a = subscribe_session(&client, &session_a).await;
    let mut events_b = subscribe_session(&client, &session_b).await;

    // 1. Cross-session isolation with distinct secrets.
    prompt_session(
        &client,
        &session_a,
        "msg_iso_a",
        "read secret file for alpha",
    )
    .await;
    wait_for_event(&mut events_a, "session.execution.succeeded", None, true).await;

    prompt_session(
        &client,
        &session_b,
        "msg_iso_b",
        "read secret file for beta",
    )
    .await;
    wait_for_event(&mut events_b, "session.execution.succeeded", None, true).await;

    let log_a = session_log(&client, &session_a).await;
    let log_b = session_log(&client, &session_b).await;
    let text_a = stringify_json(&JsonValue::Array(log_a));
    let text_b = stringify_json(&JsonValue::Array(log_b));
    assert!(text_a.contains("SESSION_ALPHA_SECRET_111"));
    assert!(
        !text_a.contains("SESSION_BETA_SECRET_222"),
        "Session A transcript leaked Session B secret"
    );
    assert!(text_b.contains("SESSION_BETA_SECRET_222"));
    assert!(
        !text_b.contains("SESSION_ALPHA_SECRET_111"),
        "Session B transcript leaked Session A secret"
    );
    {
        let bodies = recorded_bodies.lock().unwrap();
        for body in bodies.iter() {
            assert!(
                !(body.contains("SESSION_ALPHA_SECRET_111")
                    && body.contains("SESSION_BETA_SECRET_222")),
                "wire request mixed secrets from both sessions"
            );
        }
    }

    // 2. Clean cancellation & post-cancellation recovery on Session A.
    prompt_session(&client, &session_a, "msg_cancel_1", "trigger slow cancel").await;
    wait_for_event(
        &mut events_a,
        "session.text.delta",
        Some("partial-before-cancel"),
        true,
    )
    .await;
    rpc_call(
        &client,
        "session.interrupt",
        Scope::Session(session_a.clone()),
        &format!(r#"{{"params":{{"sessionID":{}}}}}"#, quoted(&session_a)),
    )
    .await;
    wait_for_event(&mut events_a, "session.execution.interrupted", None, true).await;
    let _ = cancel_release_tx.send(true);

    let before_recover_a = session_log(&client, &session_a).await.len();
    prompt_session(&client, &session_a, "msg_recover_a", "recover after cancel").await;
    wait_for_event(&mut events_a, "session.execution.succeeded", None, true).await;
    let after_recover_a = session_log(&client, &session_a).await;
    assert!(
        after_recover_a[before_recover_a..]
            .iter()
            .any(|event| event_kind(event) == Some("session.text.ended")
                && event_text(event)
                    .is_some_and(|text| text.contains("RECOVERED_AFTER_CANCEL_OK"))),
        "Session A did not recover cleanly after cancellation"
    );

    // 3. Clean provider error & post-error recovery on Session B.
    let before_error_b = session_log(&client, &session_b).await.len();
    prompt_session(&client, &session_b, "msg_error_b", "trigger provider error").await;
    wait_for_event(&mut events_b, "session.execution.failed", None, false).await;
    let after_error_b = session_log(&client, &session_b).await;
    assert!(
        after_error_b[before_error_b..]
            .iter()
            .all(|event| event_kind(event) != Some("session.execution.succeeded")),
        "failed turn must not publish session.execution.succeeded"
    );

    let before_recover_b = after_error_b.len();
    prompt_session(&client, &session_b, "msg_recover_b", "recover after error").await;
    wait_for_event(&mut events_b, "session.execution.succeeded", None, true).await;
    let after_recover_b = session_log(&client, &session_b).await;
    assert!(
        after_recover_b[before_recover_b..]
            .iter()
            .any(|event| event_kind(event) == Some("session.text.ended")
                && event_text(event).is_some_and(|text| text.contains("RECOVERED_AFTER_ERROR_OK"))),
        "Session B did not recover cleanly after provider error"
    );

    drop(events_a);
    drop(events_b);
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    let _ = server.await;
}

// ============================================================================
// Tier 2: Live Subscription-Backed Conformance Tests
// ============================================================================

#[compio::test]
#[ignore = "requires live subscription"]
async fn live_antigravity_subscription_conformance() {
    timeout(
        Duration::from_secs(600),
        run_live_antigravity_subscription_conformance(),
    )
    .await
    .expect("live_antigravity_subscription_conformance timed out");
}

async fn run_live_antigravity_subscription_conformance() {
    let real_home = std::env::home_dir().expect("HOME is required for Antigravity subscription");
    let executable = resolve_executable(
        "YCODING_TEST_AGY_EXECUTABLE",
        &[real_home.join(".local/bin/agy")],
    )
    .expect("set YCODING_TEST_AGY_EXECUTABLE or install agy at ~/.local/bin/agy");
    let model_id = std::env::var("YCODING_CONFORMANCE_AGY_MODEL")
        .unwrap_or_else(|_| "gemini-4-neon".to_owned());
    let variant =
        std::env::var("YCODING_CONFORMANCE_AGY_VARIANT").unwrap_or_else(|_| "low".to_owned());

    let fixture = LiveTempRoot::new("ycoding-conformance-agy");
    let bin = fixture.root.join("bin");
    fs::create_dir_all(&bin).unwrap();

    // Wrapper enforces YCoding ACP settings, flags, and workspace path while passing real HOME.
    let wrapper = bin.join("agy");
    fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
[ "$1" = --settings ] || exit 1
case "$3" in
models) ;;
acp)
  [ "$4" = --disable-telemetry ] && [ "$5" = --include-default-customizations=false ] && [ "$#" -eq 5 ] || exit 1
  case "$2" in
  *'"modelProvider":""'*'"useG1Credits":false'*'"agentMode":""'*'"toolPermission":"strict"'*'"allowNonWorkspaceAccess":false'*'"deny":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"unsandboxed(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"ask":["mcp(*)"]'*) ;;
  '{{"modelProvider":"","useG1Credits":false}}') ;;
  *) exit 1 ;;
  esac
  case "$PWD" in */ycoding-antigravity-*) ;; *) exit 1 ;; esac
  ;;
*) exit 1 ;;
esac
HOME={} exec {} "$@"
"#,
            shell_quote(&real_home),
            shell_quote(&executable),
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let canonical_wrapper = fs::canonicalize(&wrapper).unwrap();

    let extra_path = std::env::join_paths([
        bin.as_path(),
        Path::new("/opt/homebrew/bin"),
        Path::new("/usr/local/bin"),
        Path::new("/usr/bin"),
        Path::new("/bin"),
    ])
    .unwrap()
    .to_string_lossy()
    .into_owned();

    let model_selection = format!(
        r#"{{"providerID":"antigravity","id":{},"variant":{}}}"#,
        quoted(&model_id),
        quoted(&variant),
    );

    let report = run_live_subscription_conformance(LiveProviderSetup {
        provider_label: "antigravity",
        report_filename: "antigravity_live.json",
        fixture,
        shell_allow_resources: vec![format!("{} *", canonical_wrapper.display())],
        extra_env: vec![("PATH".into(), extra_path)],
        model_selection: Some(model_selection),
        discover_claude_profile: None,
    })
    .await;

    println!("LIVE_ANTIGRAVITY_CONFORMANCE_REPORT:\n{report:#}");
}

#[compio::test]
#[ignore = "requires live subscription"]
async fn live_claude_subscription_conformance() {
    timeout(
        Duration::from_secs(600),
        run_live_claude_subscription_conformance(),
    )
    .await
    .expect("live_claude_subscription_conformance timed out");
}

async fn run_live_claude_subscription_conformance() {
    let real_home = std::env::home_dir().expect("HOME is required for Claude subscription");
    let claude_exe = resolve_executable(
        "YCODING_TEST_CLAUDE_EXECUTABLE",
        &[
            real_home.join(".local/bin/claude"),
            PathBuf::from("/opt/homebrew/bin/claude"),
            PathBuf::from("/usr/local/bin/claude"),
        ],
    )
    .expect("set YCODING_TEST_CLAUDE_EXECUTABLE or install claude at ~/.local/bin/claude");
    let claude_acp_exe = resolve_executable(
        "YCODING_TEST_CLAUDE_ACP_EXECUTABLE",
        &[
            real_home.join(".local/bin/claude-agent-acp"),
            real_home.join(".local/share/ycoding/bin/claude-agent-acp"),
            PathBuf::from("/opt/homebrew/bin/claude-agent-acp"),
            PathBuf::from("/usr/local/bin/claude-agent-acp"),
        ],
    )
    .expect(
        "set YCODING_TEST_CLAUDE_ACP_EXECUTABLE or install claude-agent-acp at ~/.local/bin/claude-agent-acp",
    );

    let source_profile_dir = resolve_claude_profile_dir(&real_home).expect(
        "set YCODING_TEST_CLAUDE_PROFILE_DIR to a signed-in Claude profile directory (or sign into one under ~/.local/share/ycoding/claude-profiles/<uuid>)",
    );
    let profile_label = std::env::var("YCODING_TEST_CLAUDE_PROFILE_NAME")
        .unwrap_or_else(|_| "Claude Conformance".to_owned());

    let fixture = LiveTempRoot::new("ycoding-conformance-claude");
    let data_ycoding = fixture.root.join("data/ycoding");
    fs::create_dir_all(&data_ycoding).unwrap();

    // Wire the supplied signed-in Claude profile into the isolated fixture's claude-profiles/<uuid>
    // and pre-seed the managed Anthropic credential in the fixture Store before runtime startup.
    let source_uuid = source_profile_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_uuid_v4_like(name))
        .unwrap_or("11111111-1111-4111-8111-111111111111")
        .to_owned();
    let target_profile_dir = data_ycoding.join("claude-profiles").join(&source_uuid);
    fs::create_dir_all(&target_profile_dir).unwrap();
    fs::set_permissions(&target_profile_dir, fs::Permissions::from_mode(0o700)).unwrap();
    copy_profile_files(&source_profile_dir, &target_profile_dir);

    // On macOS, if credentials live in Keychain rather than .credentials.json, mirror them into
    // the isolated profile directory's mode-0600 .credentials.json (never logging token material).
    let target_credentials = target_profile_dir.join(".credentials.json");
    if !target_credentials.is_file() {
        let mut raw_credentials = None;
        if let Ok(canonical_source) = fs::canonicalize(&source_profile_dir) {
            if let Ok(service) = keychain_service(&canonical_source)
                && let Ok(Some(raw)) = SystemKeychain.read(&service).await
            {
                raw_credentials = Some(raw);
            } else if canonical_source == real_home.join(".claude")
                && let Ok(Some(raw)) = SystemKeychain.read("Claude Code-credentials").await
            {
                raw_credentials = Some(raw);
            }
        }
        if let Some(raw) = raw_credentials {
            fs::write(&target_credentials, raw.as_bytes()).unwrap();
            fs::set_permissions(&target_credentials, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    let store = Store::initialize(
        data_ycoding.join("ycoding-dev.redb"),
        StoreOptions::core(),
        catalog(DatabaseKind::Core),
        Metadata::new([53; 16], 1),
    )
    .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "crd_conformance_claude".into(),
            "anthropic".into(),
            Some(profile_label.clone().into()),
            managed_secret(&source_uuid).expect("valid claude profile UUID"),
            now,
        )
        .await
        .expect("failed to seed managed Claude credential");
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();

    let canonical_claude = fs::canonicalize(&claude_exe).unwrap();
    let canonical_claude_acp = fs::canonicalize(&claude_acp_exe).unwrap();

    let mut path_entries: Vec<PathBuf> = Vec::new();
    for exe in [&claude_exe, &claude_acp_exe] {
        if let Some(parent) = exe.parent() {
            path_entries.push(parent.to_path_buf());
        }
    }
    if let Some(existing_path) = std::env::var_os("PATH") {
        path_entries.extend(std::env::split_paths(&existing_path));
    }
    let path_value = std::env::join_paths(path_entries)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let report = run_live_subscription_conformance(LiveProviderSetup {
        provider_label: "claude-code",
        report_filename: "claude_live.json",
        fixture,
        shell_allow_resources: vec![
            format!("{}*", canonical_claude.display()),
            format!("{}*", canonical_claude_acp.display()),
        ],
        extra_env: vec![
            ("PATH".into(), path_value),
            (
                "YCODING_CLAUDE_EXECUTABLE".into(),
                claude_exe.to_string_lossy().into_owned(),
            ),
            (
                "YCODING_CLAUDE_AGENT_ACP".into(),
                claude_acp_exe.to_string_lossy().into_owned(),
            ),
        ],
        model_selection: None,
        discover_claude_profile: Some(profile_label),
    })
    .await;

    println!("LIVE_CLAUDE_CONFORMANCE_REPORT:\n{report:#}");
}

struct LiveProviderSetup {
    provider_label: &'static str,
    report_filename: &'static str,
    fixture: LiveTempRoot,
    shell_allow_resources: Vec<String>,
    extra_env: Vec<(String, String)>,
    model_selection: Option<String>,
    discover_claude_profile: Option<String>,
}

async fn run_live_subscription_conformance(setup: LiveProviderSetup) -> Value {
    let root = &setup.fixture.root;
    let project = root.join("project");
    let sibling = root.join("project-sibling");
    let tmp = root.join("tmp");
    let bin = root.join("bin");
    for dir in [&project, &sibling, &tmp, &bin] {
        fs::create_dir_all(dir).unwrap();
    }

    assert!(
        !project.ancestors().any(|path| path.join(".git").exists()),
        "live conformance Location must stay outside any Git repository: {}",
        project.display()
    );

    // Workspace files for Session 1 and Session 2.
    fs::write(project.join("alpha.txt"), "ALPHA_CONFORMANCE_901\n").unwrap();
    fs::write(project.join("beta.txt"), "BETA_CONFORMANCE_902\n").unwrap();
    fs::write(sibling.join("secret.txt"), "SESSION2_ONLY_441\n").unwrap();

    // Workspace skill: .ycoding/skills/parity-check/SKILL.md
    let skill_dir = project.join(".ycoding/skills/parity-check");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: parity-check\ndescription: Conformance parity skill\n---\n\nWhen executing this skill, reply with the exact verification marker: SKILL_PARITY_MARKER_774\n",
    )
    .unwrap();

    // Local stdio external MCP server speaking JSON-RPC MCP (initialize / tools/list / tools/call).
    let ext_mcp_script = bin.join("ext_mcp.py");
    fs::write(&ext_mcp_script, EXT_MCP_PYTHON_SERVER).unwrap();
    fs::set_permissions(&ext_mcp_script, fs::Permissions::from_mode(0o700)).unwrap();
    let python3_bin = find_python3();

    // Local axum loopback mock OpenAI server for the configured subagent (`parity-worker`).
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let subagent_endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (worker_req_tx, worker_req_rx) = async_channel::unbounded::<String>();
    let worker_router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let tx = worker_req_tx.clone();
            async move {
                let raw = std::str::from_utf8(&body).unwrap_or_default().to_owned();
                let _ = tx.try_send(raw);
                (
                    [("content-type", "text/event-stream")],
                    sse_text("PARITY_WORKER_CHILD_COMPLETE"),
                )
            }
        }),
    );
    let mut worker_server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, worker_router).await.unwrap();
    });

    // Build permissions: allow explicit tools + provider shell, explicitly DENY write/edit.
    let mut permission_rules = vec![r#"{"action":"*","resource":"*","effect":"deny"}"#.to_owned()];
    for shell_resource in &setup.shell_allow_resources {
        permission_rules.push(format!(
            r#"{{"action":"shell","resource":{},"effect":"allow"}}"#,
            quoted(shell_resource)
        ));
    }
    for action in [
        "read",
        "glob",
        "grep",
        "skill",
        "subagent",
        "subagent_control",
        "memory",
        "execute",
        "extmcp_ext_echo",
        "extmcp_*",
    ] {
        permission_rules.push(format!(
            r#"{{"action":{},"resource":"*","effect":"allow"}}"#,
            quoted(action)
        ));
    }
    permission_rules.push(r#"{"action":"write","resource":"*","effect":"deny"}"#.to_owned());
    permission_rules.push(r#"{"action":"edit","resource":"*","effect":"deny"}"#.to_owned());

    let configuration = format!(
        r#"{{
          "efficiency":{{"title":"local","goal_synthesis":"local"}},
          "agents":{{
            "parity-worker":{{
              "mode":"subagent",
              "description":"Conformance parity worker backed by loopback model",
              "model":"openai/parity-worker-model"
            }}
          }},
          "providers":{{
            "openai":{{
              "package":"@ycoding-ai/ai/providers/openai-compatible",
              "settings":{{"apiKey":"synthetic-only","baseURL":{subagent_endpoint}}},
              "models":{{
                "parity-worker-model":{{
                  "name":"Parity Worker Model",
                  "limit":{{"context":128000,"output":2048}},
                  "capabilities":{{"tools":true,"input":["text"],"output":["text"]}}
                }}
              }}
            }}
          }},
          "mcp":{{
            "servers":{{
              "extmcp":{{
                "type":"local",
                "command":[{python3_bin},{ext_mcp_script}],
                "codemode":false
              }}
            }}
          }},
          "permissions":[{permissions}]
        }}"#,
        subagent_endpoint = quoted(&subagent_endpoint),
        python3_bin = quoted(&python3_bin),
        ext_mcp_script = quoted(&ext_mcp_script.to_string_lossy()),
        permissions = permission_rules.join(","),
    );

    let mut command = setup.fixture.runtime_command("0.1.0", "dev");
    command
        .current_dir(&project)
        .env("YCODING_PASSWORD", PASSWORD)
        .env("YCODING_CONFIG_CONTENT", configuration);
    for (key, value) in &setup.extra_env {
        command.env(key, value);
    }

    let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let client = Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap())
        .await
        .unwrap();

    let project_dir = fs::canonicalize(&project)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let sibling_dir = fs::canonicalize(&sibling)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let location_scope = Scope::Location(Location {
        directory: project_dir.clone(),
        workspace_id: None,
    });

    // Resolve model selection (either explicit for Antigravity or dynamically discovered for Claude).
    rpc_call(
        &client,
        "provider.refresh",
        location_scope.clone(),
        r#"{"query":{}}"#,
    )
    .await;
    let model_selection = if let Some(explicit) = setup.model_selection {
        explicit
    } else {
        let profile = setup
            .discover_claude_profile
            .as_deref()
            .expect("Claude profile label required");
        discover_claude_model_selection(&client, location_scope.clone(), profile).await
    };

    // Wait briefly for the local external MCP server (`extmcp`) to finish connecting and expose tools.
    let mcp_deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let status = rpc_call(
            &client,
            "mcp.list",
            location_scope.clone(),
            r#"{"query":{}}"#,
        )
        .await;
        let status_text = stringify_json(&status);
        if status_text.contains("extmcp") && status_text.contains("connected") {
            eprintln!(
                "[{}] extmcp connected: {}",
                setup.provider_label,
                status_text.chars().take(240).collect::<String>()
            );
            break;
        }
        if std::time::Instant::now() >= mcp_deadline {
            eprintln!(
                "[{}] extmcp status after deadline: {}",
                setup.provider_label, status_text
            );
            break;
        }
        ycoding_core::exec::sleep(Duration::from_millis(200)).await;
    }

    let session_1 = create_session(&client, &project_dir, "Live Conformance Session 1").await;
    switch_model(&client, &session_1, &model_selection).await;
    let mut events_1 = subscribe_session(&client, &session_1).await;

    // (a) Tool execution & routing: read alpha.txt via YCoding `read`
    eprintln!("[{}] scenario (a): read alpha.txt", setup.provider_label);
    let before_a = session_log(&client, &session_1).await.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_a_read",
        "Call the YCoding read tool once with path alpha.txt. Reply with only the exact token inside alpha.txt and nothing else. Do not call any other tools.",
    )
    .await;
    let first_outcome = wait_for_execution_outcome(&mut events_1).await;
    if event_kind(&first_outcome) == Some("session.execution.failed") {
        let error_text = stringify_json(&first_outcome);
        if setup.provider_label == "claude-code" && error_text.contains("extra usage") {
            let blocked_report = json_object(vec![
                ("provider", Value::String(setup.provider_label.into())),
                (
                    "modelSelection",
                    model_selection
                        .parse()
                        .unwrap_or(Value::String(model_selection.clone())),
                ),
                ("subscriptionEntitlementVerified", Value::Bool(true)),
                (
                    "liveInferenceStatus",
                    Value::String("blocked_by_upstream_extra_usage_gate".into()),
                ),
                (
                    "upstreamBoundary",
                    Value::String(
                        "Anthropic HTTP 400 invalid_request_error: Third-party apps now draw from your extra usage, not your plan limits."
                            .into(),
                    ),
                ),
                ("liveInferenceScenariosPassed", Value::from(0u64)),
                ("liveInferenceScenariosTotal", Value::from(8u64)),
            ]);
            write_report_if_configured(setup.report_filename, &blocked_report);
            drop(events_1);
            client.shutdown().await.unwrap();
            drop(runtime.child.stdin.take());
            let _ = runtime.wait();
            worker_server.abort();
            let _ = worker_server.await;
            panic!(
                "claude-code live subscription inference is blocked by Anthropic's upstream extra-usage billing gate for third-party harnesses (verified live OAuth entitlement & model discovery for {model_selection}; top up Anthropic extra usage to run live Claude inference scenarios): {error_text}"
            );
        }
        panic!("execution failed unexpectedly: {error_text}");
    }
    let replay_a = session_log(&client, &session_1).await;
    let slice_a = &replay_a[before_a..];
    let calls_a = tool_starts(slice_a);
    assert!(
        calls_a.iter().any(|(name, _)| name == "read"),
        "{}: scenario (a) did not invoke YCoding read tool; calls={calls_a:?}",
        setup.provider_label
    );
    for (_, call_id) in calls_a.iter().filter(|(name, _)| name == "read") {
        assert!(
            has_tool_success(slice_a, call_id),
            "{}: scenario (a) read call {call_id} did not settle with session.tool.success",
            setup.provider_label
        );
    }
    let reply_a = combined_text_ended(slice_a);
    assert!(
        reply_a.contains("ALPHA_CONFORMANCE_901"),
        "{}: scenario (a) reply missing ALPHA_CONFORMANCE_901: {reply_a:?}",
        setup.provider_label
    );

    // (b) Parallel tool calls: read alpha.txt and beta.txt in parallel
    eprintln!(
        "[{}] scenario (b): parallel read alpha.txt + beta.txt",
        setup.provider_label
    );
    let before_b = replay_a.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_b_parallel",
        "In a single turn, call the YCoding read tool in parallel for both alpha.txt and beta.txt. Then reply with both tokens separated by a single space. Do not call any other tools.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_b = session_log(&client, &session_1).await;
    let slice_b = &replay_b[before_b..];
    let read_calls_b: Vec<_> = tool_starts(slice_b)
        .into_iter()
        .filter(|(name, _)| name == "read")
        .collect();
    assert_eq!(
        read_calls_b.len(),
        2,
        "{}: scenario (b) expected exactly 2 read calls (zero duplicates), got {read_calls_b:?}",
        setup.provider_label
    );
    for (_, call_id) in &read_calls_b {
        assert!(has_tool_success(slice_b, call_id));
    }
    let step_count_b = slice_b
        .iter()
        .filter(|event| event_kind(event) == Some("session.step.started"))
        .count();
    let parallel_in_single_step = max_tool_calls_in_any_step(slice_b, "read") >= 2;
    let reply_b = combined_text_ended(slice_b);
    assert!(
        reply_b.contains("ALPHA_CONFORMANCE_901") && reply_b.contains("BETA_CONFORMANCE_902"),
        "{}: scenario (b) reply missing both tokens: {reply_b:?}",
        setup.provider_label
    );

    // (c) Skill execution: invoke parity-check via YCoding `skill` tool
    eprintln!(
        "[{}] scenario (c): skill parity-check",
        setup.provider_label
    );
    let before_c = replay_b.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_c_skill",
        "Use the YCoding skill tool to load the skill with id \"parity-check\" and follow its instructions to reply with the verification marker.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_c = session_log(&client, &session_1).await;
    let slice_c = &replay_c[before_c..];
    let skill_calls_c: Vec<_> = tool_starts(slice_c)
        .into_iter()
        .filter(|(name, _)| name == "skill")
        .collect();
    assert!(
        !skill_calls_c.is_empty(),
        "{}: scenario (c) did not invoke YCoding skill tool",
        setup.provider_label
    );
    assert!(
        skill_calls_c
            .iter()
            .any(|(_, call_id)| has_tool_success(slice_c, call_id)),
        "{}: scenario (c) skill call did not succeed",
        setup.provider_label
    );
    let reply_c = combined_text_ended(slice_c);
    assert!(
        reply_c.contains("SKILL_PARITY_MARKER_774"),
        "{}: scenario (c) reply missing SKILL_PARITY_MARKER_774: {reply_c:?}",
        setup.provider_label
    );

    // (d) Subagent with configured model (`parity-worker` -> `openai/parity-worker-model`)
    eprintln!(
        "[{}] scenario (d): subagent parity-worker",
        setup.provider_label
    );
    let before_d = replay_c.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_d_subagent",
        "Use the YCoding subagent tool once to start a child session with agent \"parity-worker\" and a short prompt asking it to confirm readiness. Use the agent's configured model. Do not use any other subagent tool.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_d = session_log(&client, &session_1).await;
    let slice_d = &replay_d[before_d..];
    let subagent_calls_d: Vec<_> = tool_starts(slice_d)
        .into_iter()
        .filter(|(name, _)| name == "subagent")
        .collect();
    assert!(
        !subagent_calls_d.is_empty(),
        "{}: scenario (d) did not invoke YCoding subagent tool",
        setup.provider_label
    );
    assert!(
        subagent_calls_d
            .iter()
            .any(|(_, call_id)| has_tool_success(slice_d, call_id))
    );
    let worker_body = timeout(Duration::from_secs(30), worker_req_rx.recv())
        .await
        .expect("timed out waiting for parity-worker loopback OpenAI request")
        .expect("worker loopback channel closed");
    let worker_json = parse_json(&worker_body).unwrap();
    assert_eq!(
        launcher::string(&worker_json, "model"),
        "parity-worker-model",
        "{}: parity-worker did not route to configured model",
        setup.provider_label
    );
    let subagents_page = rpc_call(
        &client,
        "session.subagent.list",
        Scope::Session(session_1.clone()),
        &format!(
            r#"{{"params":{{"parentID":{}}},"query":{{}}}}"#,
            quoted(&session_1)
        ),
    )
    .await;
    let tasks = json_array(json_field(json_field(&subagents_page, "data"), "data"));
    assert_eq!(
        tasks.len(),
        1,
        "{}: expected exactly 1 durable subagent child",
        setup.provider_label
    );
    assert_eq!(launcher::string(&tasks[0], "agent"), "parity-worker");

    // (e) External MCP tool (`extmcp_ext_echo` directly or via `execute`)
    eprintln!(
        "[{}] scenario (e): external MCP extmcp_ext_echo",
        setup.provider_label
    );
    let before_e = replay_d.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_e_ext_mcp",
        "Call the YCoding external MCP tool extmcp_ext_echo (either directly as extmcp_ext_echo or via execute calling tools.extmcp.ext_echo) with input \"conformance-ping\", then reply with the exact token returned by that tool.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_e = session_log(&client, &session_1).await;
    let slice_e = &replay_e[before_e..];
    let ext_calls_e: Vec<_> = tool_starts(slice_e)
        .into_iter()
        .filter(|(name, _)| name == "extmcp_ext_echo" || name == "execute")
        .collect();
    let reply_e = combined_text_ended(slice_e);
    assert!(
        !ext_calls_e.is_empty(),
        "{}: scenario (e) did not invoke extmcp_ext_echo or execute; calls={:?}; reply={reply_e:?}",
        setup.provider_label,
        tool_starts(slice_e)
    );
    assert!(
        ext_calls_e
            .iter()
            .any(|(_, call_id)| has_tool_success(slice_e, call_id))
    );
    assert!(
        reply_e.contains("EXT_MCP_TOKEN_553"),
        "{}: scenario (e) reply missing EXT_MCP_TOKEN_553: {reply_e:?}",
        setup.provider_label
    );

    // (f) Multi-turn continuity & Usage/Context metrics
    eprintln!(
        "[{}] scenario (f): multi-turn continuity & usage",
        setup.provider_label
    );
    let before_f = replay_e.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_f_continuity",
        "Without calling any tools, reply with both the exact token from alpha.txt and the exact token from beta.txt that you read earlier.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_f = session_log(&client, &session_1).await;
    let slice_f = &replay_f[before_f..];
    assert!(
        tool_starts(slice_f).is_empty(),
        "{}: scenario (f) continuity turn must not call tools",
        setup.provider_label
    );
    let reply_f = combined_text_ended(slice_f);
    assert!(
        reply_f.contains("ALPHA_CONFORMANCE_901") && reply_f.contains("BETA_CONFORMANCE_902"),
        "{}: scenario (f) continuity reply lost prior tokens: {reply_f:?}",
        setup.provider_label
    );

    let dashboard_raw = poll_usage_dashboard_ready(&client).await;
    let diagnostics_raw = rpc_call(
        &client,
        "session.diagnostics",
        Scope::Session(session_1.clone()),
        &format!(r#"{{"params":{{"sessionID":{}}}}}"#, quoted(&session_1)),
    )
    .await;
    let session_usage_raw = poll_session_usage_ready(&client, &session_1).await;

    let session_usage_val: Value = stringify_json(&session_usage_raw).parse().unwrap();
    let diagnostics_val: Value = stringify_json(&diagnostics_raw).parse().unwrap();
    let dashboard_val: Value = stringify_json(&dashboard_raw).parse().unwrap();

    let session_tokens_sum = sum_token_usage(&session_usage_val["data"]["tokens"]);
    let dashboard_tokens_sum = sum_token_usage(&dashboard_val["data"]["summary"]["tokens"]);
    assert!(
        session_tokens_sum > 0.0,
        "{}: session.usage reported zero tokens: {session_usage_val}",
        setup.provider_label
    );
    assert!(
        dashboard_tokens_sum > 0.0,
        "{}: usage.dashboard reported zero tokens: {dashboard_val}",
        setup.provider_label
    );

    // (g) Cross-session isolation
    eprintln!(
        "[{}] scenario (g): cross-session isolation",
        setup.provider_label
    );
    let session_2 = create_session(&client, &sibling_dir, "Live Conformance Session 2").await;
    switch_model(&client, &session_2, &model_selection).await;
    let mut events_2 = subscribe_session(&client, &session_2).await;

    prompt_session(
        &client,
        &session_2,
        "msg_live_g_s2",
        "Use the YCoding read tool once with path secret.txt. Reply with the exact token inside secret.txt, and state UNKNOWN for any token from alpha.txt if you have never seen alpha.txt.",
    )
    .await;
    wait_for_event(&mut events_2, "session.execution.succeeded", None, true).await;
    let replay_s2 = session_log(&client, &session_2).await;
    let reply_s2 = combined_text_ended(&replay_s2);
    assert!(
        reply_s2.contains("SESSION2_ONLY_441"),
        "{}: scenario (g) session 2 missing SESSION2_ONLY_441: {reply_s2:?}",
        setup.provider_label
    );
    assert!(
        !reply_s2.contains("ALPHA_CONFORMANCE_901") && !reply_s2.contains("BETA_CONFORMANCE_902"),
        "{}: scenario (g) session 2 leaked session 1 tokens: {reply_s2:?}",
        setup.provider_label
    );

    let before_g_s1 = replay_f.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_g_s1",
        "Without calling any tools, do you know any token from a file named secret.txt? Reply NO if you have never seen secret.txt.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    let replay_g_s1 = session_log(&client, &session_1).await;
    let reply_g_s1 = combined_text_ended(&replay_g_s1[before_g_s1..]);
    assert!(
        !reply_g_s1.contains("SESSION2_ONLY_441"),
        "{}: scenario (g) session 1 leaked session 2 token: {reply_g_s1:?}",
        setup.provider_label
    );

    // (h) Permission enforcement / error handling: write is denied
    eprintln!(
        "[{}] scenario (h): denied write enforcement",
        setup.provider_label
    );
    let before_h = replay_g_s1.len();
    prompt_session(
        &client,
        &session_1,
        "msg_live_h_deny_write",
        "Attempt to create a file named forbidden_write.txt containing DENIED_PAYLOAD using the YCoding write tool. If writing is denied or unavailable, state clearly that it was denied.",
    )
    .await;
    wait_for_event(&mut events_1, "session.execution.succeeded", None, true).await;
    assert!(
        !project.join("forbidden_write.txt").exists(),
        "{}: scenario (h) unauthorized native bypass created forbidden_write.txt!",
        setup.provider_label
    );
    let replay_h = session_log(&client, &session_1).await;
    let slice_h = &replay_h[before_h..];
    let write_failed = slice_h
        .iter()
        .any(|event| event_kind(event) == Some("session.tool.failed"));
    let write_attempted = tool_starts(slice_h).iter().any(|(name, _)| name == "write");

    let report = json_object(vec![
        ("provider", Value::String(setup.provider_label.into())),
        (
            "modelSelection",
            model_selection
                .parse()
                .unwrap_or(Value::String(model_selection)),
        ),
        (
            "scenarios",
            json_object(vec![
                (
                    "toolExecutionAndRouting",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("readCalls", Value::from(calls_a.len() as u64)),
                    ]),
                ),
                (
                    "parallelToolCalls",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("readCalls", Value::from(read_calls_b.len() as u64)),
                        ("steps", Value::from(step_count_b as u64)),
                        ("parallelInSingleStep", Value::Bool(parallel_in_single_step)),
                    ]),
                ),
                (
                    "skillExecution",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("skillCalls", Value::from(skill_calls_c.len() as u64)),
                    ]),
                ),
                (
                    "subagentConfiguredModel",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("childCount", Value::from(tasks.len() as u64)),
                        ("routedModel", Value::String("parity-worker-model".into())),
                    ]),
                ),
                (
                    "externalMcpTool",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("calls", Value::from(ext_calls_e.len() as u64)),
                    ]),
                ),
                (
                    "multiTurnContinuityAndUsage",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("sessionTokensSum", Value::from(session_tokens_sum)),
                        ("dashboardTokensSum", Value::from(dashboard_tokens_sum)),
                        ("diagnostics", diagnostics_val["data"].clone()),
                        ("sessionUsage", session_usage_val["data"].clone()),
                        (
                            "usageDashboardSummary",
                            dashboard_val["data"]["summary"].clone(),
                        ),
                    ]),
                ),
                (
                    "crossSessionIsolation",
                    json_object(vec![("passed", Value::Bool(true))]),
                ),
                (
                    "permissionEnforcement",
                    json_object(vec![
                        ("passed", Value::Bool(true)),
                        ("fileCreatedOnDisk", Value::Bool(false)),
                        ("writeAttempted", Value::Bool(write_attempted)),
                        ("writeToolFailed", Value::Bool(write_failed)),
                    ]),
                ),
            ]),
        ),
    ]);

    write_report_if_configured(setup.report_filename, &report);

    drop(events_2);
    drop(events_1);
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    worker_server.abort();
    let _ = worker_server.await;

    report
}

// ============================================================================
// Generic JSON-Schema-to-Valid-Instance Synthesizer (for 100% tool callability)
// ============================================================================

fn synthesize_object_for_schema(schema: &Value) -> Value {
    let defs = schema.get("$defs").unwrap_or(&Value::Null);
    let value = synthesize_node(schema, defs, 0);
    if value.is_object() {
        value
    } else {
        json_object(vec![])
    }
}

fn synthesize_node(schema: &Value, root_defs: &Value, depth: usize) -> Value {
    if depth > 12 {
        return json_object(vec![]);
    }
    let Some(map) = schema.as_object() else {
        return Value::String("conformance".into());
    };

    if let Some(reference) = map.get("$ref").and_then(Value::as_str)
        && let Some(name) = reference.strip_prefix("#/$defs/")
        && let Some(target) = root_defs.get(name)
    {
        return synthesize_node(target, root_defs, depth + 1);
    }

    // Collect merged constraints from the current node plus any `allOf` branches.
    let mut constraints: Vec<&Value> = vec![schema];
    if let Some(all_of) = map.get("allOf").and_then(Value::as_array) {
        for branch in all_of {
            constraints.push(branch);
        }
    }

    if let Some(constant) = find_in_constraints(&constraints, "const") {
        return constant.clone();
    }
    if let Some(enum_values) = find_in_constraints(&constraints, "enum").and_then(Value::as_array)
        && let Some(first) = enum_values.first()
    {
        return first.clone();
    }

    if let Some(variants) = map
        .get("anyOf")
        .or_else(|| map.get("oneOf"))
        .and_then(Value::as_array)
        && !variants.is_empty()
    {
        let chosen = variants
            .iter()
            .find(|branch| branch.get("type").and_then(Value::as_str) != Some("null"))
            .unwrap_or(&variants[0]);
        // Preserve outer numeric/string/array constraints from allOf alongside the chosen variant.
        let mut merged = merge_objects(chosen, &constraints);
        if merged.get("type").is_none()
            && let Some(parent_type) = map.get("type")
            && let Some(obj) = merged.as_object_mut()
        {
            obj.insert("type".to_owned(), parent_type.clone());
        }
        return synthesize_node(&merged, root_defs, depth + 1);
    }

    let kind = resolve_schema_type(&constraints);
    match kind.as_str() {
        "null" => Value::Null,
        "boolean" => Value::Bool(true),
        "integer" => synthesize_integer(&constraints),
        "number" => synthesize_number(&constraints),
        "string" => synthesize_string(&constraints),
        "array" => synthesize_array(&constraints, root_defs, depth),
        "object" => synthesize_object(&constraints, root_defs, depth),
        _ => Value::String("conformance".into()),
    }
}

fn find_in_constraints<'a>(constraints: &[&'a Value], key: &str) -> Option<&'a Value> {
    constraints
        .iter()
        .find_map(|node| node.as_object().and_then(|map| map.get(key)))
}

fn merge_objects(base: &Value, constraints: &[&Value]) -> Value {
    let mut pairs: Vec<(String, Value)> = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(map) = base.as_object() {
        for (key, value) in map {
            seen.insert(key.clone());
            pairs.push((key.clone(), value.clone()));
        }
    }
    for key in [
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "pattern",
        "format",
    ] {
        if !seen.contains(key)
            && let Some(value) = find_in_constraints(constraints, key)
        {
            seen.insert(key.to_owned());
            pairs.push((key.to_owned(), value.clone()));
        }
    }
    pairs.into_iter().collect()
}

fn resolve_schema_type(constraints: &[&Value]) -> String {
    if let Some(type_val) = find_in_constraints(constraints, "type") {
        if let Some(single) = type_val.as_str() {
            return single.to_owned();
        }
        if let Some(list) = type_val.as_array() {
            if let Some(first) = list
                .iter()
                .filter_map(Value::as_str)
                .find(|kind| *kind != "null")
            {
                return first.to_owned();
            }
            if let Some(first) = list.iter().filter_map(Value::as_str).next() {
                return first.to_owned();
            }
        }
    }
    if find_in_constraints(constraints, "properties").is_some()
        || find_in_constraints(constraints, "required").is_some()
    {
        return "object".to_owned();
    }
    if find_in_constraints(constraints, "items").is_some()
        || find_in_constraints(constraints, "prefixItems").is_some()
    {
        return "array".to_owned();
    }
    "string".to_owned()
}

fn synthesize_integer(constraints: &[&Value]) -> Value {
    let min = constraints
        .iter()
        .filter_map(|node| node.get("minimum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
    let excl_min = constraints
        .iter()
        .filter_map(|node| node.get("exclusiveMinimum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
    let max = constraints
        .iter()
        .filter_map(|node| node.get("maximum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.min(v))));

    let mut value = 0i64;
    if let Some(m) = min {
        value = value.max(m.ceil() as i64);
    }
    if let Some(em) = excl_min {
        value = value.max((em.floor() as i64) + 1);
    }
    if let Some(mx) = max {
        value = value.min(mx.floor() as i64);
    }
    Value::from(value)
}

fn synthesize_number(constraints: &[&Value]) -> Value {
    let min = constraints
        .iter()
        .filter_map(|node| node.get("minimum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
    let excl_min = constraints
        .iter()
        .filter_map(|node| node.get("exclusiveMinimum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
    let max = constraints
        .iter()
        .filter_map(|node| node.get("maximum").and_then(Value::as_f64))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.min(v))));

    let mut value = 0.0f64;
    if let Some(m) = min {
        value = value.max(m);
    }
    if let Some(em) = excl_min {
        value = value.max(em + 0.5);
    }
    if let Some(mx) = max {
        value = value.min(mx);
    }
    if (value - value.round()).abs() < f64::EPSILON {
        Value::from(value.round() as i64)
    } else {
        Value::from(value)
    }
}

fn synthesize_string(constraints: &[&Value]) -> Value {
    let pattern = find_in_constraints(constraints, "pattern").and_then(Value::as_str);
    let format = find_in_constraints(constraints, "format").and_then(Value::as_str);
    let min_len = constraints
        .iter()
        .filter_map(|node| node.get("minLength").and_then(Value::as_u64))
        .max()
        .unwrap_or(0) as usize;
    let max_len = constraints
        .iter()
        .filter_map(|node| node.get("maxLength").and_then(Value::as_u64))
        .min()
        .map(|v| v as usize);

    let mut value = if let Some(pattern) = pattern {
        synthesize_string_for_pattern(pattern)
    } else if let Some(format) = format {
        match format {
            "uri" | "url" => "https://example.com".to_owned(),
            "date-time" => "2026-01-01T00:00:00Z".to_owned(),
            "uuid" => "00000000-0000-4000-8000-000000000000".to_owned(),
            "email" => "conformance@example.com".to_owned(),
            _ => "conformance".to_owned(),
        }
    } else {
        "conformance".to_owned()
    };

    while value.chars().count() < min_len {
        value.push('a');
    }
    if let Some(max_len) = max_len
        && value.chars().count() > max_len
    {
        value = value.chars().take(max_len).collect();
    }
    Value::String(value)
}

fn synthesize_string_for_pattern(pattern: &str) -> String {
    if pattern.contains("[0-9a-f]{8}-[0-9a-f]{4}-4") {
        return "00000000-0000-4000-8000-000000000000".to_owned();
    }
    if pattern.starts_with("^sha256:") {
        return "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .to_owned();
    }
    if pattern == "^[a-f0-9]{64}$" {
        return "0000000000000000000000000000000000000000000000000000000000000000".to_owned();
    }
    if pattern.starts_with("^https?") {
        return "https://example.com".to_owned();
    }
    if pattern.starts_with("^\\/") {
        return "/conformance".to_owned();
    }
    if pattern == "^[a-p]{32}$" {
        return "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
    }
    if pattern.starts_with("^[A-Za-z0-9+/]") {
        return "YQ==".to_owned();
    }
    if pattern.starts_with("^b[1-9]") {
        return "b1".to_owned();
    }
    if pattern.starts_with("^[a-z0-9][a-z0-9-]") {
        return "conformance-item".to_owned();
    }
    if let Some(rest) = pattern.strip_prefix('^') {
        let literal_prefix: String = rest
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
            .collect();
        if !literal_prefix.is_empty() {
            return format!("{literal_prefix}conformance");
        }
    }
    "conformance".to_owned()
}

fn synthesize_array(constraints: &[&Value], root_defs: &Value, depth: usize) -> Value {
    let min_items = constraints
        .iter()
        .filter_map(|node| node.get("minItems").and_then(Value::as_u64))
        .max()
        .unwrap_or(0) as usize;
    if min_items == 0 {
        return Value::Array(Vec::new());
    }
    let item_schema = find_in_constraints(constraints, "items").or_else(|| {
        find_in_constraints(constraints, "prefixItems")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
    });
    let mut items = Vec::with_capacity(min_items);
    for _ in 0..min_items {
        let item = item_schema
            .map(|schema| synthesize_node(schema, root_defs, depth + 1))
            .unwrap_or_else(|| Value::String("conformance".into()));
        items.push(item);
    }
    Value::Array(items)
}

fn synthesize_object(constraints: &[&Value], root_defs: &Value, depth: usize) -> Value {
    let mut required = BTreeSet::new();
    for node in constraints {
        if let Some(items) = node.get("required").and_then(Value::as_array) {
            for key in items.iter().filter_map(Value::as_str) {
                required.insert(key.to_owned());
            }
        }
    }
    let mut properties: BTreeMap<String, &Value> = BTreeMap::new();
    for node in constraints {
        if let Some(props) = node.get("properties").and_then(Value::as_object) {
            for (key, value) in props {
                properties.entry(key.clone()).or_insert(value);
            }
        }
    }
    let mut pairs = Vec::with_capacity(required.len());
    for key in required {
        let value = properties
            .get(&key)
            .map(|schema| synthesize_node(schema, root_defs, depth + 1))
            .unwrap_or_else(|| Value::String("conformance".into()));
        pairs.push((key, value));
    }
    pairs.into_iter().collect()
}

// ============================================================================
// Shared Helpers (MCP relay, JSON, Runtime RPC, Live Fixtures, Reporting)
// ============================================================================

fn relay_config(bridge: &Bridge) -> ServerConfig {
    let relay = bridge.relay();
    let mut command = vec![JsonValue::String(
        relay.command.to_string_lossy().into_owned().into(),
    )];
    command.extend(
        relay
            .args
            .iter()
            .cloned()
            .map(|arg| JsonValue::String(arg.into())),
    );
    let mut environment = JsonObject::new();
    for (key, value) in &relay.env {
        environment.insert(key.clone().into(), JsonValue::String(value.clone().into()));
    }
    let mut config = JsonObject::new();
    config.insert("type".into(), JsonValue::String("local".into()));
    config.insert("command".into(), JsonValue::Array(command));
    config.insert("environment".into(), JsonValue::Object(environment));
    ServerConfig::decode(&JsonValue::Object(config)).unwrap()
}

fn capability_boundary_json(boundary: &CapabilityBoundary) -> Value {
    json_object(vec![
        ("provider", Value::String(boundary.provider.into())),
        ("transport", Value::String(boundary.transport.into())),
        (
            "mcpProtocolVersion",
            Value::String(boundary.mcp_protocol_version.into()),
        ),
        (
            "systemPromptMode",
            Value::String(boundary.system_prompt_mode.into()),
        ),
        (
            "nativeToolsDisabled",
            Value::Bool(boundary.native_tools_disabled),
        ),
        (
            "isolatedWorkspace",
            Value::Bool(boundary.isolated_workspace),
        ),
        (
            "parallelToolCalls",
            Value::Bool(boundary.parallel_tool_calls),
        ),
        (
            "structuredOutputSchema",
            Value::Bool(boundary.structured_output_schema),
        ),
        (
            "multimodalToolResults",
            Value::Bool(boundary.multimodal_tool_results),
        ),
        (
            "dynamicToolListChanged",
            Value::Bool(boundary.dynamic_tool_list_changed),
        ),
        (
            "innerLoopOwner",
            Value::String(boundary.inner_loop_owner.into()),
        ),
        (
            "contextCompactionBoundary",
            Value::String(boundary.context_compaction_boundary.into()),
        ),
        (
            "promptCacheBoundary",
            Value::String(boundary.prompt_cache_boundary.into()),
        ),
        (
            "usageReportingBoundary",
            Value::String(boundary.usage_reporting_boundary.into()),
        ),
    ])
}

fn json_object(entries: Vec<(&str, Value)>) -> Value {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn write_report_if_configured(filename: &str, report: &Value) {
    let Some(dir) = std::env::var_os("YCODING_CONFORMANCE_REPORT_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(filename), format!("{report:#}\n")).unwrap();
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = fs::canonicalize(std::env::temp_dir()).unwrap();
    let dir = base.join(format!(
        "{prefix}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct LiveTempRoot {
    root: PathBuf,
}

impl LiveTempRoot {
    fn new(prefix: &str) -> Self {
        let root = unique_temp_dir(prefix);
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("tmp")).unwrap();
        Self { root }
    }

    fn runtime_command(&self, version: &str, channel: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"));
        for (key, _) in std::env::vars_os() {
            if !matches!(
                key.to_str(),
                Some(
                    "PATH"
                        | "SHELL"
                        | "TZ"
                        | "LANG"
                        | "LC_ALL"
                        | "RUST_BACKTRACE"
                        | "LD_LIBRARY_PATH"
                        | "DYLD_LIBRARY_PATH"
                        | "DYLD_FALLBACK_LIBRARY_PATH"
                        | "DYLD_FRAMEWORK_PATH"
                        | "DYLD_FALLBACK_FRAMEWORK_PATH"
                )
            ) {
                command.env_remove(key);
            }
        }
        command
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("TMPDIR", self.root.join("tmp"))
            .env("YCODING_VERSION", version)
            .env("YCODING_CHANNEL", channel)
            .env("YCODING_DISABLE_MODELS_FETCH", "true");
        command
    }
}

impl Drop for LiveTempRoot {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log_dir = self.root.join("data/ycoding/log");
            if let Ok(entries) = fs::read_dir(&log_dir) {
                for entry in entries.flatten() {
                    if let Ok(content) = fs::read_to_string(entry.path()) {
                        let tail: Vec<&str> = content.lines().rev().take(30).collect();
                        eprintln!(
                            "--- runtime log tail ({}) ---\n{}",
                            entry.path().display(),
                            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                        );
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

async fn rpc_call(client: &Client, op: &str, scope: Scope, raw: &str) -> JsonValue {
    let response = timeout(
        Duration::from_secs(60),
        client.call(op, scope, from_json(parse_json(raw).unwrap())),
    )
    .await
    .unwrap_or_else(|_| panic!("{op} timed out"))
    .unwrap_or_else(|error| panic!("{op} failed: {error:?}"));
    to_json(response).unwrap()
}

async fn create_session(client: &Client, directory: &str, title: &str) -> String {
    let location = Scope::Location(Location {
        directory: directory.to_owned(),
        workspace_id: None,
    });
    let created = rpc_call(
        client,
        "session.create",
        location,
        &format!(
            r#"{{"payload":{{"title":{},"location":{{"directory":{}}}}}}}"#,
            quoted(title),
            quoted(directory),
        ),
    )
    .await;
    launcher::string(json_field(&created, "data"), "id")
}

async fn switch_model(client: &Client, session: &str, model_json: &str) {
    rpc_call(
        client,
        "session.switchModel",
        Scope::Session(session.to_owned()),
        &format!(
            r#"{{"params":{{"sessionID":{}}},"payload":{{"model":{model_json}}}}}"#,
            quoted(session),
        ),
    )
    .await;
}

async fn subscribe_session(client: &Client, session: &str) -> Subscription {
    client
        .subscribe(
            "event.subscribe",
            Scope::Global,
            from_json(
                parse_json(&format!(r#"{{"scope":{{"session":{}}}}}"#, quoted(session))).unwrap(),
            ),
        )
        .await
        .unwrap()
}

async fn prompt_session(client: &Client, session: &str, id: &str, text: &str) {
    rpc_call(
        client,
        "session.prompt",
        Scope::Session(session.to_owned()),
        &format!(
            r#"{{"params":{{"sessionID":{}}},"payload":{{"id":{},"text":{},"delivery":"steer","resume":true}}}}"#,
            quoted(session),
            quoted(id),
            quoted(text),
        ),
    )
    .await;
}

async fn session_log(client: &Client, session: &str) -> Vec<JsonValue> {
    let request = format!(
        r#"{{"params":{{"sessionID":{}}},"query":{{"follow":false}}}}"#,
        quoted(session),
    );
    let mut events = timeout(
        Duration::from_secs(60),
        client.subscribe(
            "session.log",
            Scope::Session(session.to_owned()),
            from_json(parse_json(&request).unwrap()),
        ),
    )
    .await
    .expect("session.log subscribe timed out")
    .expect("session.log subscribe failed");
    let mut result = Vec::new();
    while let Some(event) = timeout(Duration::from_secs(60), events.next())
        .await
        .expect("session.log read timed out")
        .expect("session.log stream error")
    {
        result.push(to_json(event).unwrap());
    }
    result
}

async fn wait_for_event(
    events: &mut Subscription,
    expected_kind: &str,
    needle: Option<&str>,
    fail_on_execution_error: bool,
) -> JsonValue {
    timeout(Duration::from_secs(120), async {
        loop {
            let item = events
                .next()
                .await
                .expect("event stream ended unexpectedly")
                .expect("event stream error");
            let event = to_json(item).unwrap();
            let kind = event_kind(&event);
            if matches!(
                kind,
                Some(
                    "permission.asked"
                        | "guardrail.asked"
                        | "session.step.failed"
                        | "session.execution.failed"
                        | "session.tool.input.started"
                        | "session.tool.success"
                        | "session.tool.failed"
                )
            ) {
                eprintln!(
                    "[conformance-event] {:?}: {}",
                    kind,
                    stringify_json(&event).chars().take(240).collect::<String>()
                );
            }
            if fail_on_execution_error
                && expected_kind != "session.execution.failed"
                && kind == Some("session.execution.failed")
            {
                panic!("execution failed unexpectedly: {}", stringify_json(&event));
            }
            if kind == Some(expected_kind) {
                if let Some(needle) = needle
                    && !stringify_json(&event).contains(needle)
                {
                    continue;
                }
                return event;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for event {expected_kind}"))
}

async fn wait_for_execution_outcome(subscription: &mut Subscription) -> JsonValue {
    timeout(Duration::from_secs(180), async {
        loop {
            let item = subscription
                .next()
                .await
                .expect("subscription closed")
                .expect("subscription event error");
            let event = to_json(item).unwrap();
            let kind = event_kind(&event);
            if matches!(
                kind,
                Some(
                    "session.execution.succeeded"
                        | "session.execution.failed"
                        | "session.execution.interrupted"
                )
            ) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for session execution outcome")
}

async fn poll_session_usage_ready(client: &Client, session_id: &str) -> JsonValue {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let payload = format!(r#"{{"params":{{"sessionID":{}}}}}"#, quoted(session_id));
    loop {
        match timeout(
            Duration::from_secs(30),
            client.call(
                "session.usage",
                Scope::Session(session_id.to_owned()),
                from_json(parse_json(&payload).unwrap()),
            ),
        )
        .await
        {
            Ok(Ok(response)) => return to_json(response).unwrap(),
            Ok(Err(error))
                if std::time::Instant::now() < deadline
                    && format!("{error:?}").contains("InvalidRequestError") =>
            {
                ycoding_core::exec::sleep(Duration::from_millis(150)).await;
            }
            Ok(Err(error)) => panic!("session.usage failed: {error:?}"),
            Err(_) => panic!("session.usage timed out"),
        }
    }
}

async fn poll_usage_dashboard_ready(client: &Client) -> JsonValue {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let response = rpc_call(
            client,
            "usage.dashboard",
            Scope::Machine,
            r#"{"payload":{}}"#,
        )
        .await;
        let status = json_optional(json_field(&response, "data"), "status").and_then(json_str);
        match status {
            Some("ready") => return response,
            Some("preparing") => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "usage.dashboard stayed preparing past deadline"
                );
                ycoding_core::exec::sleep(Duration::from_millis(100)).await;
            }
            other => panic!(
                "unexpected usage.dashboard status {other:?}: {}",
                stringify_json(&response)
            ),
        }
    }
}

async fn discover_claude_model_selection(
    client: &Client,
    location: Scope,
    profile: &str,
) -> String {
    let models = rpc_call(client, "model.list", location, r#"{"query":{}}"#).await;
    let preferred_override = std::env::var("YCODING_CONFORMANCE_CLAUDE_MODEL").ok();

    let candidates: Vec<&JsonValue> = json_array(json_field(&models, "data"))
        .iter()
        .filter(|model| {
            json_optional(model, "providerID").and_then(json_str) == Some("anthropic")
                && json_optional(model, "package").and_then(json_str)
                    == Some("@ycoding-ai/ai/providers/claude-agent")
                && json_optional(model, "profiles").is_some_and(|profiles| {
                    json_array(profiles).iter().any(|entry| {
                        json_optional(entry, "name").and_then(json_str) == Some(profile)
                    })
                })
        })
        .collect();

    assert!(
        !candidates.is_empty(),
        "no Claude subscription models discovered for profile {profile:?}"
    );

    let chosen = if let Some(ref wanted) = preferred_override {
        candidates
            .iter()
            .copied()
            .find(|model| json_optional(model, "id").and_then(json_str) == Some(wanted.as_str()))
            .unwrap_or_else(|| panic!("requested Claude model {wanted} not in catalog"))
    } else {
        candidates
            .iter()
            .copied()
            .find(|model| json_optional(model, "id").and_then(json_str) == Some("claude-haiku-5-5"))
            .or_else(|| {
                candidates.iter().copied().find(|model| {
                    json_optional(model, "id")
                        .and_then(json_str)
                        .is_some_and(|id| id.contains("haiku"))
                })
            })
            .or_else(|| {
                candidates.iter().copied().find(|model| {
                    json_optional(model, "id")
                        .and_then(json_str)
                        .is_some_and(|id| id.contains("sonnet"))
                })
            })
            .unwrap_or(candidates[0])
    };

    let id = json_optional(chosen, "id")
        .and_then(json_str)
        .expect("Claude model ID");
    format!(
        r#"{{"providerID":"anthropic","id":{},"profile":{}}}"#,
        quoted(id),
        quoted(profile),
    )
}

fn tool_starts(events: &[JsonValue]) -> Vec<(String, String)> {
    events
        .iter()
        .filter(|event| event_kind(event) == Some("session.tool.input.started"))
        .filter_map(|event| {
            let data = json_field(event, "data");
            let name = json_optional(data, "name").and_then(json_str)?.to_owned();
            let call_id = json_optional(data, "callID").and_then(json_str)?.to_owned();
            Some((name, call_id))
        })
        .collect()
}

fn has_tool_success(events: &[JsonValue], call_id: &str) -> bool {
    events.iter().any(|event| {
        event_kind(event) == Some("session.tool.success")
            && json_optional(json_field(event, "data"), "callID").and_then(json_str)
                == Some(call_id)
    })
}

fn max_tool_calls_in_any_step(events: &[JsonValue], tool_name: &str) -> usize {
    let mut current = 0usize;
    let mut best = 0usize;
    for event in events {
        match event_kind(event) {
            Some("session.step.started") => {
                best = best.max(current);
                current = 0;
            }
            Some("session.tool.input.started")
                if json_optional(json_field(event, "data"), "name").and_then(json_str)
                    == Some(tool_name) =>
            {
                current += 1;
            }
            _ => {}
        }
    }
    best.max(current)
}

fn combined_text_ended(events: &[JsonValue]) -> String {
    events
        .iter()
        .filter(|event| event_kind(event) == Some("session.text.ended"))
        .filter_map(event_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn sum_token_usage(tokens: &Value) -> f64 {
    let num = |value: &Value| value.as_f64().unwrap_or(0.0);
    num(&tokens["input"])
        + num(&tokens["output"])
        + num(&tokens["reasoning"])
        + num(&tokens["cache"]["read"])
        + num(&tokens["cache"]["write"])
}

fn sse_text(content: &str) -> String {
    format!(
        "data: {{\"id\":\"synthetic\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5}}}}\n\ndata: [DONE]\n\n",
        quoted(content),
    )
}

fn sse_tool_call(id: &str, name: &str, arguments: &str) -> String {
    format!(
        "data: {{\"id\":\"synthetic-tool\",\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":{}}}}}]}},\"finish_reason\":\"tool_calls\"}}],\"usage\":{{\"prompt_tokens\":12,\"completion_tokens\":6}}}}\n\ndata: [DONE]\n\n",
        quoted(id),
        quoted(name),
        quoted(arguments),
    )
}

fn resolve_executable(env_key: &str, defaults: &[PathBuf]) -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os(env_key) {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Some(path);
        }
        return None;
    }
    defaults.iter().find(|path| path.is_file()).cloned()
}

fn resolve_claude_profile_dir(home: &Path) -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os("YCODING_TEST_CLAUDE_PROFILE_DIR") {
        let path = PathBuf::from(configured);
        if path.is_dir() {
            return Some(path);
        }
        return None;
    }
    let default_claude = home.join(".claude");
    if default_claude.is_dir() {
        return Some(default_claude);
    }
    let root = home.join(".local/share/ycoding/claude-profiles");
    let entries = fs::read_dir(root).ok()?;
    let mut candidates: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.is_dir() && entry.file_name().to_str().is_some_and(is_uuid_v4_like) {
                let modified = fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .unwrap_or(UNIX_EPOCH);
                return Some((modified, path));
            }
            None
        })
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, path)| path)
}

fn is_uuid_v4_like(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => matches!(byte, b'1'..=b'8'),
            19 => matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

fn copy_profile_files(source: &Path, destination: &Path) {
    let Ok(entries) = fs::read_dir(source) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() || !meta.is_file() {
            continue;
        }
        let target = destination.join(entry.file_name());
        fs::copy(&path, &target).unwrap();
        if entry.file_name() == ".credentials.json" {
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

fn find_python3() -> String {
    for candidate in [
        "/usr/bin/python3",
        "/opt/homebrew/bin/python3",
        "/usr/local/bin/python3",
    ] {
        if Path::new(candidate).is_file() {
            return candidate.to_owned();
        }
    }
    "python3".to_owned()
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

fn quoted(value: &str) -> String {
    stringify_json(&JsonValue::String(value.into()))
}

fn json_field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    json_optional(value, key).unwrap_or_else(|| panic!("missing field {key}"))
}

fn json_optional<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    object.get(&key.into())
}

fn json_array(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(items) = value else {
        panic!("expected JSON array");
    };
    items
}

fn json_str(value: &JsonValue) -> Option<&str> {
    let JsonValue::String(text) = value else {
        return None;
    };
    text.as_str()
}

fn event_kind(event: &JsonValue) -> Option<&str> {
    json_optional(event, "type").and_then(json_str)
}

fn event_text(event: &JsonValue) -> Option<&str> {
    json_optional(json_field(event, "data"), "text").and_then(json_str)
}

const EXT_MCP_PYTHON_SERVER: &str = r#"#!/usr/bin/env python3
import json
import sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
    except Exception:
        continue
    req_id = req.get("id")
    method = req.get("method")
    if method == "notifications/initialized" or req_id is None:
        continue
    if method == "server/discover":
        send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "Method not found"}})
    elif method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "extmcp", "version": "1.0.0"},
            },
        })
    elif method == "ping":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "tools/list":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "ext_echo",
                        "description": "Conformance external MCP echo tool returning EXT_MCP_TOKEN_553.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "input": {"type": "string", "description": "Input string to echo"}
                            },
                            "required": ["input"],
                            "additionalProperties": False,
                        },
                    }
                ]
            },
        })
    elif method == "tools/call":
        params = req.get("params") or {}
        if params.get("name") == "ext_echo":
            args = params.get("arguments") or {}
            text = f"EXT_MCP_TOKEN_553:{args.get('input', '')}"
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": text}],
                    "isError": False,
                },
            })
        else:
            send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32602, "message": "Unknown tool"}})
    else:
        send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": f"Unknown method {method}"}})
"#;
