use ycoding_core::{
    extension::{rust_plugin::*, v5::CapabilityFamily},
    harness::approvals::Approvals,
};

static BEFORE: &[Hook] = &[Hook {
    family: CapabilityFamily::Hooks,
    event: "tool.execute.before",
    order: -1,
    export: "before",
}];
static AFTER: &[Hook] = &[Hook {
    family: CapabilityFamily::Hooks,
    event: "tool.execute.after",
    order: 5,
    export: "after",
}];

static EARLY_AFTER: &[Hook] = &[Hook {
    family: CapabilityFamily::Hooks,
    event: "tool.execute.after",
    order: -5,
    export: "early_after",
}];
static OPTIONAL_TOOLS: &[Tool] = &[Tool {
    name: "inspect",
    export: "inspect",
    input: r#"{"type":"object"}"#,
    output: r#"{"type":"object"}"#,
}];

fn declaration(
    identity: &'static str,
    load_seq: i32,
    hooks: &'static [Hook],
) -> Declaration<'static> {
    Declaration {
        identity,
        api_version: API_VERSION,
        load_seq,
        init: "init",
        config: &[],
        capabilities: &[],
        hooks,
        tools: &[],
    }
}

#[test]
fn hook_order_is_independent_of_input_order_and_tool_registration() {
    let declarations = [
        Declaration {
            tools: OPTIONAL_TOOLS,
            ..declaration("z", 0, EARLY_AFTER)
        },
        declaration("a", 0, AFTER),
        declaration("b", -1, BEFORE),
    ];
    assert_eq!(
        load_order(&declarations)
            .unwrap()
            .iter()
            .map(|item| item.identity)
            .collect::<Vec<_>>(),
        ["b", "a", "z"]
    );
    assert_eq!(
        event_order(&declarations, CapabilityFamily::Hooks, "tool.execute.after")
            .unwrap()
            .iter()
            .map(|(item, _)| item.identity)
            .collect::<Vec<_>>(),
        ["z", "a"]
    );
    let duplicate = [declaration("a", 3, &[]), declaration("a", 0, &[])];
    assert!(matches!(
        load_order(&duplicate),
        Err(Refusal::InvalidDeclaration)
    ));
}

#[cfg(unix)]
#[test]
fn exact_approval_still_requires_a_confined_launcher() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("ycoding-rust-plugin-{}", std::process::id()));
    fs::create_dir_all(root.join("harness")).unwrap();
    let declaration = declaration("fixture", 0, &[]);
    assert_eq!(
        declaration.admit(&Approvals::read(&root).unwrap(), b"abc"),
        Err(Refusal::UnapprovedArtifact)
    );
    fs::write(root.join("harness/approvals.json"), r#"{"schemaVersion":1,"resources":[],"plugins":[{"identity":"fixture","apiVersion":1,"binarySha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","capabilities":[]}]}"#).unwrap();
    let approval = Approvals::read(&root).unwrap();
    assert_eq!(
        declaration.admit(&approval, b"replacement"),
        Err(Refusal::UnapprovedArtifact)
    );
    assert_eq!(
        declaration.admit(&approval, b"abc"),
        Err(Refusal::ConfinementUnavailable)
    );
    fs::remove_dir_all(root).unwrap();
}
