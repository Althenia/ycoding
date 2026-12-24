include!("policy_fixture.rs");
use std::{fs, sync::Arc};
use ycoding_ai::llm::ToolResultValue;
use ycoding_core::{
    platform::{filesystem::mutation, git},
    process::guardrails::{Guardrails, Limits, Settings},
    tools::{
        builtin::{filesystem, write::Write},
        context::{Context, policy::LeafPolicy},
        registry::{Options, Registry},
    },
};
use ycoding_schema::{JsonValue, parse_json, permission};

fn captured(structured: JsonValue) -> (String, String) {
    let JsonValue::Object(structured) = structured else {
        panic!("expected structured output")
    };
    let Some(JsonValue::Array(files)) = structured.get(&"files".into()) else {
        panic!("a completed write must report its file change")
    };
    let [JsonValue::Object(file)] = files.as_slice() else {
        panic!("expected one file change")
    };
    let text = |key: &str| match file.get(&key.into()) {
        Some(JsonValue::String(value)) => value.as_str().unwrap().to_owned(),
        _ => panic!("missing {key}"),
    };
    assert!(text("patch").contains("@@"));
    (text("file"), text("status"))
}

#[compio::test]
async fn creates_overwrites_preserves_bom_and_permission_denial_has_no_effect() {
    let fixture = Fixture::default();
    fixture.session("ses_write", None, 2, false, None);
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    });
    let root = std::env::temp_dir().join(format!(
        "tool_write_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let policy = Arc::new(LeafPolicy {
        permissions: fixture.permissions(),
        guardrails: Guardrails::new(
            fixture.authority(),
            Settings {
                workdir: root.to_string_lossy().as_ref().into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            fixture.publisher(),
        ),
    });
    let registry = Registry::new(
        Arc::new(ycoding_core::resources::tool_output_store::Store::new(
            &ycoding_core::resources::config::Roots::development(&root).unwrap(),
        )),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    );
    let _scope = registry
        .register(
            vec![(
                "write".into(),
                Arc::new(Write {
                    lsp: None,
                    paths: Arc::new(filesystem::Paths {
                        directory: fs::canonicalize(&root).unwrap(),
                        data: root.join("data"),
                        git: Arc::new(git::Service::new(1024 * 1024)),
                    }),
                    files: Arc::new(mutation::Service::default()),
                    policy,
                }),
            )],
            Options::direct(),
        )
        .unwrap();
    let context = Context::new("ses_write", "test", "msg_write", "call_write").unwrap();
    assert_eq!(registry.materialize(&[]).definitions[0].input_schema, parse_json(r#"{"type":"object","properties":{"path":{"type":"string","description":"File path to write. Relative paths resolve within the active Location. Absolute paths inside that Location are accepted; external absolute paths require external_directory approval."},"content":{"type":"string","description":"Content to write to the file"}},"required":["path","content"],"additionalProperties":false}"#).unwrap());
    assert_eq!(registry.materialize(&[]).definitions[0].output_schema, Some(parse_json(r#"{"type":"object","properties":{"operation":{"type":"string","enum":["write"]},"target":{"type":"string"},"resource":{"type":"string"},"existed":{"type":"boolean"},"files":{"type":"array","items":{"type":"object","properties":{"file":{"type":"string"},"patch":{"type":"string"},"additions":{"type":"integer","minimum":0},"deletions":{"type":"integer","minimum":0},"status":{"type":"string","enum":["added","modified"]}},"required":["file","patch","additions","deletions","status"],"additionalProperties":false}}},"required":["operation","target","resource","existed","files"],"additionalProperties":false}"#).unwrap()));
    let output = registry
        .materialize(&[])
        .invoke(
            "write",
            parse_json(r#"{"path":"src/new.txt","content":"created"}"#).unwrap(),
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        output.result,
        ToolResultValue::Text(JsonValue::String(
            "Created file successfully: src/new.txt".into()
        ))
    );
    assert_eq!(
        fs::read_to_string(root.join("src/new.txt")).unwrap(),
        "created"
    );
    assert_eq!(
        captured(output.output.unwrap().structured),
        ("src/new.txt".into(), "added".into())
    );
    fs::write(root.join("src/new.txt"), "\u{feff}before").unwrap();
    let output = registry
        .materialize(&[])
        .invoke(
            "write",
            parse_json(r#"{"path":"src/new.txt","content":"\ufeff\ufeffafter"}"#).unwrap(),
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        output.result,
        ToolResultValue::Text(JsonValue::String(
            "Wrote file successfully: src/new.txt".into()
        ))
    );
    assert_eq!(
        fs::read_to_string(root.join("src/new.txt")).unwrap(),
        "\u{feff}after"
    );
    assert_eq!(
        captured(output.output.unwrap().structured),
        ("src/new.txt".into(), "modified".into())
    );
    let large = format!(
        r#"{{"path":"src/large.txt","content":"{}"}}"#,
        "line of text\\n".repeat(200_000)
    );
    let output = registry
        .materialize(&[])
        .invoke("write", parse_json(&large).unwrap(), context.clone())
        .await
        .unwrap();
    let JsonValue::Object(structured) = output.output.unwrap().structured else {
        panic!("expected structured output")
    };
    let Some(JsonValue::Array(files)) = structured.get(&"files".into()) else {
        panic!("a large write must still report its file change")
    };
    let [JsonValue::Object(file)] = files.as_slice() else {
        panic!("expected one file change")
    };
    assert_eq!(
        file.get(&"patch".into()),
        Some(&JsonValue::String("".into()))
    );
    assert_eq!(
        file.get(&"additions".into()),
        Some(&JsonValue::Number(200_000.0))
    );
    let mut patches = Vec::new();
    for letter in ["a", "b"] {
        let content = format!(
            r#"{{"path":"src/half.txt","content":"{}"}}"#,
            letter.repeat(1_900_000)
        );
        let output = registry
            .materialize(&[])
            .invoke("write", parse_json(&content).unwrap(), context.clone())
            .await
            .unwrap();
        let JsonValue::Object(structured) = output.output.unwrap().structured else {
            panic!("expected structured output")
        };
        let Some(JsonValue::Array(files)) = structured.get(&"files".into()) else {
            panic!("expected a file change")
        };
        let [JsonValue::Object(file)] = files.as_slice() else {
            panic!("expected one file change")
        };
        let Some(JsonValue::String(patch)) = file.get(&"patch".into()) else {
            panic!("expected patch text")
        };
        patches.push(patch.len());
    }
    assert!(patches[0] > 1_900_000);
    assert_eq!(patches[1], 0);
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "edit".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    });
    let output = registry
        .materialize(&[])
        .invoke(
            "write",
            parse_json(r#"{"path":"src/denied.txt","content":"forbidden"}"#).unwrap(),
            context,
        )
        .await
        .unwrap();
    assert_eq!(
        output.result,
        ToolResultValue::Error(JsonValue::String("Unable to write src/denied.txt".into()))
    );
    assert!(!root.join("src/denied.txt").exists());
    assert!(
        registry
            .materialize(&fixture.rules.lock().unwrap())
            .definitions
            .is_empty()
    );
    fs::remove_dir_all(root).unwrap();
}
