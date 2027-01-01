#[path = "../operation_generation.rs"]
mod operation_generation;

use std::{collections::HashSet, fs, process::Command};

#[test]
fn operation_generation_rejects_invalid_contracts() {
    let annotation = r#"option (ycoding.v5.operation) = {
      operation_id: 3000 diagnostic_name: "test.read" roles: LOCAL_CLIENT
      scope: MACHINE mutation: READ settlement: COMPLETED paging: UNPAGED
      streaming: INLINE sensitivity: PRIVATE
    };"#;
    for (name, methods, first, error) in [
        (
            "duplicate",
            format!(
                "rpc Read(Empty) returns (Empty) {{ {annotation} }} rpc Again(Empty) returns (Empty) {{ {annotation} }}"
            ),
            3000,
            "duplicate operation ID",
        ),
        (
            "missing",
            "rpc Read(Empty) returns (Empty);".into(),
            3000,
            "missing operation annotation",
        ),
        (
            "range",
            format!("rpc Read(Empty) returns (Empty) {{ {annotation} }}"),
            3001,
            "outside declared range",
        ),
        (
            "unknown",
            format!(
                "rpc Read(Empty) returns (Empty) {{ {} }}",
                annotation.replace(
                    "operation_id: 3000",
                    "operation_id: 3000 error_types: \"ycoding.v5.Missing\""
                )
            ),
            3000,
            "unknown operation type",
        ),
    ] {
        let dir =
            std::env::temp_dir().join(format!("ycoding-operation-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("fixture.proto"),
            format!(
                r#"syntax = "proto2"; package ycoding.v5;
import "ycoding/v5/foundation.proto"; import "ycoding/v5/operations.proto";
option (ycoding.v5.operation_range) = {{ first: {first} last: 3999 }};
service Fixture {{ {methods} }}"#
            ),
        )
        .unwrap();
        let result = Command::new(std::env::var("PROTOC").unwrap_or_else(|_| "protoc".into()))
            .arg(format!(
                "--proto_path={}/../../protocol",
                env!("CARGO_MANIFEST_DIR")
            ))
            .arg(format!("--proto_path={}", dir.display()))
            .arg("--include_imports")
            .arg(format!(
                "--descriptor_set_out={}/contract.bin",
                dir.display()
            ))
            .arg(dir.join("fixture.proto"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let types = HashSet::from(["ycoding.v5.Empty".to_owned()]);
        assert!(
            operation_generation::read_public_events(&fs::read(dir.join("contract.bin")).unwrap())
                .unwrap()
                .is_empty()
        );
        operation_generation::validate_codec_names(&fs::read(dir.join("contract.bin")).unwrap())
            .unwrap();
        assert!(
            operation_generation::read_constraints(&fs::read(dir.join("contract.bin")).unwrap())
                .unwrap()
                .is_empty()
        );
        let result = operation_generation::read_operations(
            &fs::read(dir.join("contract.bin")).unwrap(),
            &types,
        );
        assert!(result.unwrap_err().contains(error));
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn canonical_descriptor_and_metadata_are_extracted() {
    use prost::Message;
    let dir =
        std::env::temp_dir().join(format!("ycoding-operation-positive-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::write(dir.join("fixture.proto"), r#"syntax = "proto2"; package ycoding.v5;
import "ycoding/v5/foundation.proto"; import "ycoding/v5/operations.proto";
option (ycoding.v5.operation_range) = { first: 3000 last: 3999 };
message Checked { required int64 value = 1 [(ycoding.v5.constraints) = { integer_min: "-9007199254740991" integer_max: "9007199254740991" domain_obligations: "packages/schema/src/schema.ts#PositiveInt" }]; required LosslessString native = 2 [(ycoding.v5.constraints) = { domain_obligations: "rust/crates/runtime/src/connector/credentials.rs#Credentials" }]; }
service Fixture { rpc Read(Checked) returns (Empty) { option (ycoding.v5.operation) = {
operation_id: 3000 diagnostic_name: "test.read" roles: LOCAL_CLIENT roles: LOCAL_CLIENT scope: MACHINE mutation: READ settlement: COMPLETED paging: UNPAGED streaming: INLINE sensitivity: PRIVATE
}; } }"#).unwrap();
    let result = Command::new(std::env::var("PROTOC").unwrap_or_else(|_| "protoc".into()))
        .arg(format!("--proto_path={}/protocol", root.display()))
        .arg(format!("--proto_path={}", dir.display()))
        .arg("--include_imports")
        .arg(format!(
            "--descriptor_set_out={}/contract.bin",
            dir.display()
        ))
        .arg(dir.join("fixture.proto"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(dir.join("contract.bin")).unwrap();
    let types = HashSet::from([
        "ycoding.v5.Checked".to_owned(),
        "ycoding.v5.Empty".to_owned(),
    ]);
    let operations = operation_generation::read_operations(&bytes, &types).unwrap();
    assert_eq!(operations.len(), 1);
    let roles = operation_generation::read_role_allowlists(&operations, &[1, 2, 3, 4, 5]).unwrap();
    assert_eq!(roles[&1], [3000]);
    for role in [2, 3, 4, 5] {
        assert!(roles[&role].is_empty());
    }
    assert!(
        operation_generation::read_role_allowlists(&operations, &[2])
            .unwrap_err()
            .contains("unknown operation role")
    );
    let descriptor =
        ycoding_protocol::v5::OperationDescriptor::decode(operations[0].1.as_slice()).unwrap();
    assert_eq!(descriptor.operation_id, 3000);
    assert_eq!(descriptor.request_type, "ycoding.v5.Checked");
    assert_eq!(descriptor.result_type, "ycoding.v5.Empty");
    ycoding_protocol::validate_binary("ycoding.v5.OperationDescriptor", &operations[0].1).unwrap();
    assert!(
        operation_generation::read_constraints(&bytes).unwrap()["ycoding.v5.Checked.1"]
            .rule
            .contains("integer_min: Some(-9007199254740991)")
    );
    assert_eq!(
        operation_generation::read_constraints(&bytes).unwrap()["ycoding.v5.Checked.1"].obligations,
        ["packages/schema/src/schema.ts#PositiveInt"]
    );
    assert_eq!(
        operation_generation::read_constraints(&bytes).unwrap()["ycoding.v5.Checked.2"].obligations,
        ["rust/crates/runtime/src/connector/credentials.rs#Credentials"]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_domain_owners_reject_unscoped_paths() {
    let dir = std::env::temp_dir().join(format!("ycoding-native-owner-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for source in [
        "rust/crates/runtime/src/../connector/credentials.rs#Credentials",
        "rust/crates/unknown/src/handler.rs#Handler",
    ] {
        fs::write(
            dir.join("fixture.proto"),
            format!(
                r#"syntax = "proto2"; package ycoding.v5;
import "ycoding/v5/foundation.proto"; import "ycoding/v5/operations.proto";
message Checked {{ required LosslessString value = 1 [(ycoding.v5.constraints) = {{ domain_obligations: "{source}" }}]; }}"#
            ),
        )
        .unwrap();
        let result = Command::new(std::env::var("PROTOC").unwrap_or_else(|_| "protoc".into()))
            .arg(format!("--proto_path={}/protocol", root.display()))
            .arg(format!("--proto_path={}", dir.display()))
            .arg("--include_imports")
            .arg(format!(
                "--descriptor_set_out={}/contract.bin",
                dir.display()
            ))
            .arg(dir.join("fixture.proto"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{source}");
        assert_eq!(
            operation_generation::read_constraints(&fs::read(dir.join("contract.bin")).unwrap())
                .err()
                .as_deref(),
            Some("invalid domain obligation source"),
            "{source}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_027_descriptor_membership_is_exhaustive_and_partitioned_by_role() {
    use std::collections::BTreeMap;
    use ycoding_protocol::v5::{PeerRole, ScopeKind};
    let operations = &*ycoding_protocol::OPERATIONS;
    assert_eq!(
        operations
            .iter()
            .filter(|op| !matches!(op.operation_id, 7011 | 7012))
            .count(),
        310
    );
    assert_eq!(operations.len(), 312);
    for (name, id, roles) in [
        ("meeting.review", 7011, &[1, 2, 3][..]),
        ("meeting.revise", 7012, &[1, 2, 3][..]),
        ("providerUsage.refreshInterval.get", 2089, &[1][..]),
        ("providerUsage.refreshInterval.set", 2090, &[1][..]),
        ("session.skills", 4062, &[1, 2, 3][..]),
        ("session.resolveSkillConflict", 4056, &[1, 2, 3][..]),
        ("session.team.shell.list", 5014, &[1, 2, 3][..]),
        ("session.team.shell.control", 5061, &[1, 2, 3][..]),
        ("session.rename", 4055, &[1, 2, 3][..]),
        ("session.fork", 4022, &[1, 2, 3][..]),
        ("session.move", 4042, &[1][..]),
        ("session.relocate", 5062, &[2, 3][..]),
        ("mcp.app.call", 2087, &[1, 2, 3][..]),
        ("mcp.app.resource", 2088, &[1, 2, 3][..]),
        ("incident.report", 2064, &[1, 2, 3][..]),
        ("incident.recent", 2065, &[1, 2, 3][..]),
        ("incident.guidance.get", 2066, &[1, 2, 3][..]),
        ("incident.guidance.clear", 2067, &[1, 2, 3][..]),
        ("session.permission.reject", 4088, &[1][..]),
        ("session.subagent.switchModel", 4089, &[1][..]),
        ("remote.enroll", 3053, &[1][..]),
        ("monitoring.get", 3058, &[1, 2, 3][..]),
        ("dots.allow", 2086, &[1][..]),
        ("dots.attach", 2071, &[1, 2, 3][..]),
        ("dots.detach", 2074, &[1, 2, 3][..]),
        ("dots.remove", 2075, &[1, 2, 3][..]),
        ("agent.settings.get", 2112, &[1, 2, 3][..]),
        ("agent.settings.set", 2113, &[1, 2, 3][..]),
        ("provider.auth.refresh", 5053, &[2, 3][..]),
        ("workspace.open", 5057, &[1, 2, 3][..]),
        ("fs.browse", 5058, &[1, 2, 3][..]),
        ("decision.list", 4102, &[1][..]),
        ("session.turn.start", 4113, &[1][..]),
        ("session.turn.steer", 4114, &[1][..]),
        ("session.turn.interrupt", 4115, &[1][..]),
        ("native.mcp.list", 4116, &[1][..]),
        ("native.mcp.call", 4117, &[1][..]),
        ("session.message.rate", 4129, &[1, 2, 3][..]),
        ("session.regenerate", 4130, &[1, 2, 3][..]),
        ("session.scenario.save", 4131, &[1, 2, 3][..]),
        ("session.scenario.list", 4132, &[1, 2, 3][..]),
        ("session.pending.edit", 4133, &[1, 2, 3][..]),
        ("session.interaction.detail", 4134, &[1, 2, 3][..]),
        ("session.subagent.removeFinished", 4135, &[1][..]),
        ("cue.profile", 4136, &[1][..]),
        ("session.subagent.control", 4137, &[1][..]),
        ("session.revert.clear", 4057, &[1, 2, 3][..]),
        ("session.revert.commit", 4058, &[1][..]),
        ("session.revert.stage", 4059, &[1, 2, 3][..]),
        ("vcs.branch", 3050, &[1, 2, 3][..]),
        ("vcs.diff", 3051, &[1, 2, 3][..]),
        ("vcs.status", 3052, &[1][..]),
        ("mcp.add", 2036, &[1, 2, 3][..]),
        ("mcp.connect", 2037, &[1, 2, 3][..]),
        ("mcp.disconnect", 2038, &[1, 2, 3][..]),
        ("mcp.list", 2039, &[1, 2, 3][..]),
        ("mcp.resource.catalog", 2041, &[1, 2, 3][..]),
        ("index.subscribe", 4118, &[1, 2, 3][..]),
        ("index.unsubscribe", 4119, &[1, 2, 3][..]),
        ("session.log.read", 4126, &[1, 2, 3][..]),
        ("session.artifact.read", 5056, &[1, 2, 3][..]),
        ("session.artifact.resolve", 5059, &[1, 2, 3][..]),
        ("session.artifact.list", 5060, &[1, 2, 3][..]),
    ] {
        let operation = operations
            .iter()
            .find(|operation| operation.diagnostic_name == name)
            .unwrap();
        assert_eq!(operation.operation_id, id, "{name}");
        assert_eq!(operation.roles, roles, "{name}");
        if matches!(id, 2036..=2039 | 2041) {
            assert_eq!(operation.scope, ScopeKind::Location as i32, "{name}");
            assert_eq!(operation.role_scopes.len(), 2, "{name}");
            for role in [PeerRole::RemoteClient, PeerRole::Relay] {
                assert!(
                    operation.role_scopes.iter().any(|rule| {
                        rule.role == role as i32
                            && rule.scopes
                                == [ScopeKind::Session as i32, ScopeKind::Workspace as i32]
                    }),
                    "{name} for {role:?}"
                );
            }
        }
    }
    for (name, id) in [
        ("remote.mcp.get", 3054),
        ("remote.mcp.set", 3055),
        ("mcp.request", 5044),
        ("artifact.demo.preview", 5045),
        ("artifact.demo.export", 5046),
        ("local.app.register", 5047),
        ("local.app.list", 5048),
        ("local.app.revoke", 5049),
        ("local.app.open", 5050),
        ("local.app.status", 5051),
        ("local.app.http", 5052),
        ("session.dots.targets", 4090),
        ("session.dots.status", 4091),
        ("session.dots.bind", 4092),
        ("session.dots.unbind", 4093),
        ("session.dots.send", 4094),
        ("session.dots.pause", 4095),
        ("session.dots.resume", 4096),
        ("session.dots.exchange.create", 4097),
        ("session.dots.exchange.read", 4098),
        ("session.dots.delegation.status", 4099),
        ("session.dots.delegation.create", 4100),
        ("session.dots.delegation.revoke", 4101),
    ] {
        assert!(
            operations
                .iter()
                .all(|operation| operation.diagnostic_name != name && operation.operation_id != id),
            "retired operation {name} ({id}) must have no descriptor"
        );
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut patterns: BTreeMap<Vec<i32>, usize> = BTreeMap::new();
    for operation in operations {
        assert!(
            ids.insert(operation.operation_id),
            "duplicate id {}",
            operation.operation_id
        );
        assert!(
            names.insert(operation.diagnostic_name.clone()),
            "duplicate name {}",
            operation.diagnostic_name
        );
        assert!(
            !operation.roles.is_empty(),
            "{} has no role",
            operation.diagnostic_name
        );
        *patterns.entry(operation.roles.clone()).or_default() += 1;
        for ty in [&operation.request_type, &operation.result_type] {
            assert_ne!(
                ycoding_protocol::validate_binary(ty, &[])
                    .err()
                    .map(|error| error.0),
                Some("unknown type"),
                "{} type {ty}",
                operation.diagnostic_name
            );
        }
        for ty in &operation.error_types {
            assert_ne!(
                ycoding_protocol::validate_binary(ty, &[])
                    .err()
                    .map(|error| error.0),
                Some("unknown type"),
                "{} error type {ty}",
                operation.diagnostic_name
            );
        }
        let public_types: HashSet<&str> = ycoding_protocol::PUBLIC_EVENTS
            .iter()
            .map(|(_, _, _, ty)| *ty)
            .collect();
        for event in &operation.event_types {
            assert!(
                public_types.contains(event.as_str())
                    || event == "ycoding.v5.PublicEvent"
                    || event == "ycoding.v5.SessionLogItem"
                    || event == "ycoding.v5.IndexNotice",
                "{} event type {event} is not a declared public event",
                operation.diagnostic_name
            );
        }
    }
    assert_eq!(
        patterns,
        BTreeMap::from([
            (vec![1], 142),
            (vec![1, 2, 3], 152),
            (vec![2, 3], 14),
            (vec![2], 4),
        ]),
        "a new operation role pattern or count needs an explicit assertion mapping"
    );
    for (role, ids_for_role) in ycoding_protocol::OPERATION_IDS_BY_ROLE {
        let expected: Vec<u32> = operations
            .iter()
            .filter(|operation| operation.roles.contains(role))
            .map(|operation| operation.operation_id)
            .collect();
        assert_eq!(*ids_for_role, expected, "role {role} allowlist");
    }
    let mut event_names = HashSet::new();
    for (name, _, tag, _) in ycoding_protocol::PUBLIC_EVENTS {
        assert!(event_names.insert(*name), "duplicate public event {name}");
        assert!(*tag > 0, "public event {name} has no tag");
    }
}

#[test]
fn test_030_rust_generation_twice_in_scratch_is_byte_identical() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let protoc = std::env::var("PROTOC").unwrap_or_else(|_| "protoc".into());
    let types: HashSet<String> = ycoding_protocol::OPERATIONS
        .iter()
        .flat_map(|operation| {
            operation
                .error_types
                .iter()
                .cloned()
                .chain(operation.event_types.iter().cloned())
                .chain([
                    operation.request_type.clone(),
                    operation.result_type.clone(),
                ])
        })
        .collect();
    let mut outputs = Vec::new();
    for run in 0..2 {
        let dir =
            std::env::temp_dir().join(format!("ycoding-generation-{}-{run}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ycoding/v5")).unwrap();
        let mut files = Vec::new();
        for entry in fs::read_dir(root.join("protocol/ycoding/v5")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "proto") {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                fs::copy(&path, dir.join("ycoding/v5").join(&name)).unwrap();
                files.push(format!("ycoding/v5/{name}"));
            }
        }
        files.sort();
        let result = Command::new(&protoc)
            .arg(format!("--proto_path={}", dir.display()))
            .arg("--include_imports")
            .arg(format!(
                "--descriptor_set_out={}/contract.bin",
                dir.display()
            ))
            .args(&files)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = fs::read(dir.join("contract.bin")).unwrap();
        let operations = operation_generation::read_operations(&bytes, &types).unwrap();
        let roles =
            operation_generation::read_role_allowlists(&operations, &[1, 2, 3, 4, 5]).unwrap();
        let mut constraints: Vec<_> = operation_generation::read_constraints(&bytes)
            .unwrap()
            .into_iter()
            .map(|(name, field)| (name, field.rule, field.obligations))
            .collect();
        constraints.sort();
        let events = operation_generation::read_public_events(&bytes).unwrap();
        outputs.push((bytes, operations, roles, constraints, events));
        fs::remove_dir_all(dir).unwrap();
    }
    assert_eq!(
        outputs[0], outputs[1],
        "descriptor and derived generation must be reproducible"
    );
    assert_eq!(outputs[0].1.len(), ycoding_protocol::OPERATIONS.len());
}

#[test]
fn codec_name_gate_rejects_rust_and_nested_typescript_collisions() {
    let dir = std::env::temp_dir().join(format!("ycoding-codec-names-{}", std::process::id()));
    fs::create_dir_all(dir.join("ycoding/v5")).unwrap();
    for (name, definitions, reasons, count) in [
        (
            "draft",
            "message browser_action_Result {} message Browser_ActionResult {} message isolatedBrowser_action_Result {} message IsolatedBrowser_ActionResult {}",
            vec![
                "Rust ycoding::v5::BrowserActionResult",
                "Rust ycoding::v5::IsolatedBrowserActionResult",
            ],
            2,
        ),
        (
            "nested",
            "message FooBar {} enum foo_bar { VALUE = 1; } message Parent { message Child {} } message Parent_Child {}",
            vec!["Rust ycoding::v5::FooBar", "TypeScript Parent_Child"],
            3,
        ),
    ] {
        let file = dir.join(format!("ycoding/v5/{name}.proto"));
        fs::write(
            &file,
            format!("syntax = \"proto2\"; package ycoding.v5; {definitions}"),
        )
        .unwrap();
        let result = Command::new(std::env::var("PROTOC").unwrap_or_else(|_| "protoc".into()))
            .arg(format!("--proto_path={}", dir.display()))
            .arg(format!(
                "--descriptor_set_out={}/contract.bin",
                dir.display()
            ))
            .arg(file)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let error = operation_generation::validate_codec_names(
            &fs::read(dir.join("contract.bin")).unwrap(),
        )
        .unwrap_err();
        assert_eq!(error.lines().count(), count);
        for reason in reasons {
            assert!(error.contains(reason), "{error}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn meeting_descriptors_are_location_scoped_locally_and_workspace_only_remotely() {
    use ycoding_protocol::v5::{MutationClass, PeerRole, ScopeKind, Sensitivity, Settlement};
    for (id, action, mutation, result) in [
        (7000, "Capabilities", MutationClass::Read, "Capabilities"),
        (7001, "Start", MutationClass::Mutation, "Snapshot"),
        (7002, "Join", MutationClass::Mutation, "Snapshot"),
        (7003, "Snapshot", MutationClass::Read, "Snapshot"),
        (7004, "Control", MutationClass::Mutation, "Snapshot"),
        (7005, "Prompt", MutationClass::Mutation, "Snapshot"),
        (7006, "Speak", MutationClass::Mutation, "Snapshot"),
        (7007, "Leave", MutationClass::Mutation, "Snapshot"),
        (7008, "Intelligence", MutationClass::Read, "Intelligence"),
        (7009, "List", MutationClass::Read, "List"),
        (7010, "Rename", MutationClass::Mutation, "Summary"),
        (7011, "Review", MutationClass::Read, "Review"),
        (7012, "Revise", MutationClass::Mutation, "Change"),
    ] {
        let name = format!("meeting.{}", action.to_ascii_lowercase());
        let operation = ycoding_protocol::OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == name)
            .unwrap();
        assert_eq!(operation.operation_id, id, "{name}");
        let remote = [PeerRole::RemoteClient as i32, PeerRole::Relay as i32];
        assert_eq!(
            operation.roles,
            [PeerRole::LocalClient as i32, remote[0], remote[1]],
            "{name}"
        );
        assert_eq!(operation.scope, ScopeKind::Location as i32, "{name}");
        assert_eq!(operation.role_scopes.len(), remote.len(), "{name}");
        for role in remote {
            assert!(
                operation.role_scopes.iter().any(|rule| {
                    rule.role == role && rule.scopes == [ScopeKind::Workspace as i32]
                })
            );
        }
        assert_eq!(operation.sensitivity, Sensitivity::Private as i32, "{name}");
        assert_eq!(operation.settlement, Settlement::Completed as i32, "{name}");
        assert_eq!(operation.mutation, mutation as i32, "{name}");
        assert_eq!(
            operation.request_type,
            format!("ycoding.v5.Meeting{action}Request")
        );
        assert_eq!(operation.result_type, format!("ycoding.v5.Meeting{result}"));
        let request = ycoding_protocol::domain_json::message(&operation.request_type).unwrap();
        assert!(request.fields.iter().any(|field| {
            field.name == "query" && field.required && field.target == "ycoding.v5.LocationQuery"
        }));
    }
}

#[test]
fn coordination_operations_have_ids_in_declared_range_and_machine_scope() {
    use ycoding_protocol::v5;
    let expected = [
        ("coordination.settings", 6000, v5::MutationClass::Read),
        ("coordination.list", 6001, v5::MutationClass::Read),
        ("coordination.create", 6002, v5::MutationClass::Mutation),
        ("coordination.get", 6003, v5::MutationClass::Read),
        ("coordination.update", 6004, v5::MutationClass::Mutation),
        ("coordination.delete", 6005, v5::MutationClass::Mutation),
        ("coordination.attach", 6006, v5::MutationClass::Mutation),
        ("coordination.detach", 6007, v5::MutationClass::Mutation),
        ("coordination.board", 6008, v5::MutationClass::Read),
        ("coordination.continuity", 6009, v5::MutationClass::Read),
        (
            "coordination.memberExecution",
            6010,
            v5::MutationClass::Mutation,
        ),
        ("coordination.recipients.get", 6011, v5::MutationClass::Read),
        (
            "coordination.recipients.set",
            6012,
            v5::MutationClass::Mutation,
        ),
    ];
    let declared: Vec<_> = ycoding_protocol::OPERATIONS
        .iter()
        .filter(|operation| (6000..=6099).contains(&operation.operation_id))
        .map(|operation| (operation.diagnostic_name.as_str(), operation.operation_id))
        .collect();
    assert_eq!(
        declared,
        expected
            .iter()
            .map(|(name, id, _)| (*name, *id))
            .collect::<Vec<_>>()
    );
    for (name, id, mutation) in expected {
        let operation = ycoding_protocol::OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == name)
            .unwrap();
        assert_eq!(operation.operation_id, id, "{name}");
        let roles: &[i32] = if name == "coordination.memberExecution" {
            &[v5::PeerRole::LocalClient as i32]
        } else {
            &[1, 2, 3]
        };
        assert_eq!(operation.roles, roles, "{name}");
        assert!(operation.role_scopes.is_empty(), "{name}");
        assert_eq!(operation.scope, v5::ScopeKind::Machine as i32, "{name}");
        assert_eq!(operation.mutation, mutation as i32, "{name}");
        assert_eq!(
            operation.sensitivity,
            v5::Sensitivity::Private as i32,
            "{name}"
        );
        let mut errors = operation.error_types.clone();
        errors.sort();
        assert_eq!(
            errors,
            [
                "ycoding.v5.CoordinationError",
                "ycoding.v5.InvalidRequestError",
                "ycoding.v5.UnauthorizedError"
            ],
            "{name}"
        );
    }
}

#[test]
fn meeting_previews_are_transient_binary_with_an_explicit_request_and_a_bounded_result() {
    use ycoding_protocol::domain_json::{Domain, decode, encode};
    let message = "ycoding.v5.MeetingPreview";
    let body = |len: usize| {
        Domain::Object(vec![
            (
                "segment_id".encode_utf16().collect(),
                Domain::Text("moment".encode_utf16().collect()),
            ),
            ("revision".encode_utf16().collect(), Domain::Number(2.0)),
            (
                "mime".encode_utf16().collect(),
                Domain::Text("image/png".encode_utf16().collect()),
            ),
            (
                "sha256".encode_utf16().collect(),
                Domain::Text("d".repeat(64).encode_utf16().collect()),
            ),
            (
                "size_bytes".encode_utf16().collect(),
                Domain::Number(len as f64),
            ),
            (
                "data".encode_utf16().collect(),
                Domain::Bytes(vec![0xa5; len]),
            ),
        ])
    };
    let limit = 16 * 1024 * 1024;
    let bytes = encode(message, &body(limit), limit + 4096).expect("16 MiB preview");
    assert!(decode(message, &bytes).unwrap() == body(limit));
    assert!(encode(message, &body(0), limit + 4096).is_err());
    assert!(encode(message, &body(limit + 1), limit + 4096).is_err());
    assert_eq!(ycoding_protocol::limits::BULK_MESSAGE_BYTES, 67_108_864);
}
