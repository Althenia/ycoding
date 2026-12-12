#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use ycoding_core::resources::{
    discovery::markdown,
    mcp::{
        client::{Connection, Hooks},
        skills as mcp_skills,
    },
    provider_mcp::Bridge,
};
use ycoding_core::ycoding_ai::llm::ToolDefinition;
use ycoding_core::ycoding_schema::{
    DomainDecode, JsonObject, JsonValue,
    mcp::ServerConfig,
    mcp_skill::{Capability, File},
    parse_json,
};

fn runtime_bin() -> &'static Path {
    static WARMED: OnceLock<()> = OnceLock::new();
    let runtime = Path::new(env!("CARGO_BIN_EXE_ycoding-runtime"));
    // Warm up freshly linked debug executables once so OS binary scanning
    // does not consume the 5-second MCP 2026-07-28 server/discover probe window.
    WARMED.get_or_init(|| {
        let _ = std::process::Command::new(runtime)
            .arg("--version")
            .output();
    });
    runtime
}

fn tool(
    name: &str,
    description: &str,
    input_schema: &str,
    output_schema: Option<&str>,
) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        input_schema: parse_json(input_schema).unwrap(),
        output_schema: output_schema.map(|raw| parse_json(raw).unwrap()),
        cache: None,
        metadata: None,
        native: None,
    }
}

fn object_entry<V>(key: &str, value: &'static str) -> V
where
    V: From<&'static str> + FromIterator<(String, V)>,
{
    [(key.to_owned(), V::from(value))].into_iter().collect()
}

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

#[compio::test]
async fn provider_mcp_stdio_relay_speaks_2026_07_28_and_sep_2640_skills_end_to_end() {
    let runtime = runtime_bin();
    let mut bridge = Bridge::open(
        &[
            tool(
                "read",
                "Read a file from the active Session workspace.",
                r#"{"type":"object","properties":{"path":{"type":"string","description":"Workspace-relative file path"}},"required":["path"],"additionalProperties":false}"#,
                Some(
                    r#"{"type":"object","properties":{"content":{"type":"string"}},"required":["content"],"additionalProperties":false}"#,
                ),
            ),
            tool(
                "execute",
                "Run JavaScript code mode across YCoding tools.",
                r#"{"type":"object","properties":{"code":{"type":"string","description":"JavaScript program"}},"required":["code"],"additionalProperties":false}"#,
                None,
            ),
            tool(
                "subagent",
                "Start a YCoding child Session.",
                r#"{"type":"object","properties":{"agent":{"type":"string"}},"required":["agent"],"additionalProperties":false}"#,
                None,
            ),
        ],
        runtime,
    ).await
    .unwrap();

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
    let instructions = connection.instructions.as_deref().unwrap();
    assert!(instructions.contains("ycoding"));
    assert!(instructions.contains("skill://ycoding-tools/SKILL.md"));

    let tools = connection.tools().await.unwrap();
    let names = tools
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["execute", "read", "subagent"]);

    let skills = connection.skill_entries().await.unwrap();
    assert_eq!(skills.len(), 1);
    let entry = connection
        .skill_entry("skill://ycoding-tools/SKILL.md")
        .await
        .unwrap();
    assert_eq!(entry, skills[0]);

    let root_entries = connection
        .read_resource_directory("skill://ycoding-tools")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(root_entries.len(), 2);
    let ref_entries = connection
        .read_resource_directory("skill://ycoding-tools/references")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ref_entries.len(), 1);
    assert_eq!(
        ref_entries[0]["uri"],
        "skill://ycoding-tools/references/TOOLS.md"
    );

    let skill_doc = connection
        .read_skill_resource(&entry, "skill://ycoding-tools/SKILL.md")
        .await
        .unwrap();
    let File::Text {
        text: skill_text, ..
    } = skill_doc
    else {
        panic!("expected markdown text for SKILL.md");
    };
    let skill_text = skill_text.as_str().unwrap();
    let parsed = markdown::parse(skill_text).unwrap();
    mcp_skills::frontmatter(&entry, &parsed.data.json().unwrap()).unwrap();
    assert!(skill_text.contains("mcp_ycoding_read"));
    assert!(skill_text.contains("mcp_ycoding_execute"));
    assert!(skill_text.contains("mcp_ycoding_subagent"));

    let ref_doc = connection
        .read_skill_resource(&entry, "skill://ycoding-tools/references/TOOLS.md")
        .await
        .unwrap();
    let File::Text { text: ref_text, .. } = ref_doc else {
        panic!("expected markdown text for TOOLS.md");
    };
    let ref_text = ref_text.as_str().unwrap();
    assert!(ref_text.contains("Workspace-relative file path"));
    assert!(ref_text.contains("structuredContent"));

    let call = async {
        connection
            .call_tool("read", object_entry("path", "README.md"), None)
            .await
    };
    let handle = async {
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "read");
        assert_eq!(proposal.arguments["path"], "README.md");
        proposal
            .reply_value(object_entry("content", "hello from ycoding"))
            .unwrap();
    };
    let (result, ()) = futures_util::join!(call, handle);
    let result = result.unwrap();
    assert!(!result.is_error);
    assert_eq!(
        result.structured.as_ref().unwrap()["content"],
        "hello from ycoding"
    );

    connection.close().await.unwrap();
}

#[compio::test]
async fn claude_provider_mcp_stdio_relay_exposes_aliased_tool_skill_over_2026_07_28() {
    let runtime = runtime_bin();
    let bridge = Bridge::open_for_claude_with_names(
        &[(
            "read".to_owned(),
            tool(
                "tool_0",
                "read: Read a file from the workspace.",
                r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
                None,
            ),
        )],
        runtime,
    )
    .await
    .unwrap();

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
    let entry = connection
        .skill_entry("skill://ycoding-tools/SKILL.md")
        .await
        .unwrap();
    let File::Text { text, .. } = connection
        .read_skill_resource(&entry, "skill://ycoding-tools/SKILL.md")
        .await
        .unwrap()
    else {
        panic!("expected text skill");
    };
    let body = text.as_str().unwrap();
    assert!(body.contains("mcp__ycoding__tool_0"));
    assert!(body.contains("`read`"));
    connection.close().await.unwrap();
}
