use std::fs;
use std::path::PathBuf;
use ycoding_ai::{
    grok, grok_schema,
    llm::{Message, Request, ToolDefinition},
    openai_responses,
    route::Route,
};
use ycoding_schema::{JsonValue, parse_json, stringify_json};

fn builtin_input_tools() -> Vec<ToolDefinition> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/tools/builtin");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("read builtin tools dir")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.ends_with(".tool.json") || name == "memory.input-schema.json"
        })
        .collect();
    paths.sort();
    assert!(
        paths.len() >= 17,
        "expected full built-in tool schema set, found {}",
        paths.len()
    );

    let mut tools: Vec<ToolDefinition> = paths
        .into_iter()
        .map(|path| {
            let raw = fs::read_to_string(&path).expect("read tool json");
            let parsed = parse_json(&raw).expect("parse tool json");
            let stem = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap()
                .trim_end_matches(".tool.json")
                .trim_end_matches(".input-schema.json")
                .to_owned();
            let JsonValue::Object(obj) = &parsed else {
                panic!("expected object in {}", path.display());
            };
            let name = obj
                .get(&"name".into())
                .and_then(|v| match v {
                    JsonValue::String(s) => s.as_str().map(ToOwned::to_owned),
                    _ => None,
                })
                .unwrap_or(stem);
            let description = obj
                .get(&"description".into())
                .and_then(|v| match v {
                    JsonValue::String(s) => s.as_str().map(ToOwned::to_owned),
                    _ => None,
                })
                .unwrap_or_else(|| format!("Built-in tool {name}"));
            let input_schema = obj
                .get(&"inputSchema".into())
                .cloned()
                .unwrap_or(parsed.clone());
            ToolDefinition {
                name: name.into(),
                description: description.into(),
                input_schema,
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            }
        })
        .collect();
    tools.push(ycoding_core::tools::builtin::skill::SkillTool::tool_definition("skill"));
    tools.push(ycoding_core::tools::builtin::worktree::Worktree::tool_definition("worktree"));
    tools
}

#[test]
fn grok_schema_contract_repairs_all_builtin_schemas_across_both_transports() {
    let tools = builtin_input_tools();
    assert!(tools.iter().any(|t| t.name.as_str() == Some("goal")));
    assert!(tools.iter().any(|t| t.name.as_str() == Some("video_gen")));
    assert!(tools.iter().any(|t| t.name.as_str() == Some("skill")));
    assert!(tools.iter().any(|t| t.name.as_str() == Some("worktree")));
    assert!(tools.iter().any(|t| t.name.as_str() == Some("memory")));

    let original_snapshots: Vec<(String, String)> = tools
        .iter()
        .map(|t| {
            (
                t.name.as_str().unwrap().to_owned(),
                stringify_json(&t.input_schema),
            )
        })
        .collect();

    // 1. Baseline reproduction: OpenAI Responses retains the exact 19 false-property violations
    // plus top-level oneOf/discriminator on memory, skill, and worktree.
    let openai = Route::openai_responses();
    let mut baseline_req = Request::new(openai.model("gpt-5.5"));
    baseline_req.messages = vec![Message::user("ping")];
    baseline_req.tools = tools.clone();
    let baseline_prepared = openai.prepare(&baseline_req).unwrap();
    let baseline_wire = parse_json(&baseline_prepared.encoded_body).unwrap();
    let baseline_violations = grok_schema::audit_request_body(&baseline_wire);
    let goal_pointers: Vec<&str> = baseline_violations
        .iter()
        .filter(|v| v.tool_name.as_deref() == Some("goal"))
        .map(|v| v.pointer.as_str())
        .collect();
    let video_pointers: Vec<&str> = baseline_violations
        .iter()
        .filter(|v| v.tool_name.as_deref() == Some("video_gen"))
        .map(|v| v.pointer.as_str())
        .collect();
    let skill_reasons: Vec<&str> = baseline_violations
        .iter()
        .filter(|v| v.tool_name.as_deref() == Some("skill"))
        .map(|v| v.reason)
        .collect();
    let worktree_reasons: Vec<&str> = baseline_violations
        .iter()
        .filter(|v| v.tool_name.as_deref() == Some("worktree"))
        .map(|v| v.reason)
        .collect();
    let memory_reasons: Vec<&str> = baseline_violations
        .iter()
        .filter(|v| v.tool_name.as_deref() == Some("memory"))
        .map(|v| v.reason)
        .collect();
    assert_eq!(
        goal_pointers,
        vec![
            "/allOf/0/then/properties/status",
            "/allOf/0/then/properties/reason",
            "/allOf/0/then/properties/unit",
            "/allOf/0/then/properties/state",
            "/allOf/0/then/properties/evidence",
        ]
    );
    assert_eq!(
        video_pointers.len(),
        14,
        "video_pointers={video_pointers:?}"
    );
    assert_eq!(skill_reasons, vec!["top_level_one_of"]);
    assert_eq!(
        worktree_reasons,
        vec!["top_level_one_of", "top_level_discriminator"]
    );
    assert_eq!(memory_reasons, vec!["top_level_one_of"]);
    assert_eq!(
        baseline_violations.len(),
        23,
        "unexpected baseline violations: {baseline_violations:?}"
    );

    // 2. Grok 4.7 low-effort `ping` on both HTTP/SSE and WebSocket transports
    let mut emitted_tools_by_transport = Vec::new();
    for websocket in [false, true] {
        let route = grok::responses_route(websocket);
        let mut req = Request::new(route.model("grok-4.7"));
        req.messages = vec![Message::user("ping")];
        req.provider_options = Some(parse_json(r#"{"openai":{"reasoningEffort":"low"}}"#).unwrap());
        req.tools = tools.clone();

        let prepared_first = route.prepare(&req).unwrap();
        let prepared_second = route.prepare(&req).unwrap();
        assert_eq!(
            prepared_first.encoded_body, prepared_second.encoded_body,
            "deterministic prepare failed for websocket={websocket}"
        );
        assert!(
            !prepared_first.headers.contains_key("authorization"),
            "prepare must not attach credentials"
        );

        let wire = if websocket {
            openai_responses::websocket_message(&prepared_first.wire_body).unwrap()
        } else {
            parse_json(&prepared_first.encoded_body).unwrap()
        };
        let violations = grok_schema::audit_request_body(&wire);
        assert!(
            violations.is_empty(),
            "websocket={websocket} violations={violations:?}"
        );

        let body: serde_json::Value = serde_json::from_str(&stringify_json(&wire)).unwrap();
        assert_eq!(body["model"], "grok-4.7");
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["store"], false);
        assert_eq!(
            body["include"],
            serde_json::json!(["reasoning.encrypted_content"])
        );
        assert!(body.get("previous_response_id").is_none());
        if websocket {
            assert_eq!(body["type"], "response.create");
            assert!(body.get("stream").is_none());
        } else {
            assert_eq!(body["stream"], true);
        }

        let emitted_tools = body["tools"].as_array().expect("tools array");
        assert_eq!(emitted_tools.len(), tools.len());
        let emitted_names: Vec<&str> = emitted_tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        let original_names: Vec<&str> = tools.iter().map(|t| t.name.as_str().unwrap()).collect();
        assert_eq!(emitted_names, original_names);
        emitted_tools_by_transport.push(body["tools"].clone());
    }

    // Both transports serialize identical tool definitions
    assert_eq!(emitted_tools_by_transport[0], emitted_tools_by_transport[1]);

    // Original ToolDefinitions were never mutated
    let after_snapshots: Vec<(String, String)> = tools
        .iter()
        .map(|t| {
            (
                t.name.as_str().unwrap().to_owned(),
                stringify_json(&t.input_schema),
            )
        })
        .collect();
    assert_eq!(original_snapshots, after_snapshots);
}
