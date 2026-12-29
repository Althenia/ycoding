include!("policy_fixture.rs");

use std::sync::Arc;
use ycoding_core::{
    process::guardrails::{Guardrails, Limits, Settings},
    session::autonomy::{self, ExecutionMode},
    tools::{
        builtin::question::Question,
        context::{Context, policy::LeafPolicy},
        policy::{
            Effect,
            forms::Forms,
            permissions::{Permissions, SavedPermissions},
            shell_targets_for_platform, wildcard,
        },
        registry::Tool,
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, form, parse_json, permission, project_id::ProjectId,
    session_id::SessionId, stringify_json,
};
use ycoding_store::{
    IndexOrder, IndexQuery, KeyPart,
    session::{EventTable, NewEvent, SessionTable},
    tuple_key,
};

fn strs(values: &[LosslessString]) -> Vec<String> {
    values.iter().map(|v| v.to_utf8().unwrap()).collect()
}

fn set_execution(fixture: &Fixture, session: &SessionId, mode: ExecutionMode) {
    let key = tuple_key(&[KeyPart::String(session.as_lossless())]);
    fixture
        .store
        .submit(move |tx| {
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            let state = autonomy::State::read(row.autonomy.as_ref());
            if let Some(updated) = state.set_execution(mode) {
                row.autonomy = Some(updated.encode());
                row.autonomy_revision += 1;
                tx.put::<SessionTable>(&row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn permission_approved_events(fixture: &Fixture, session: &SessionId) -> Vec<JsonValue> {
    let prefix = tuple_key(&[
        KeyPart::String(session.as_lossless()),
        KeyPart::String(&"session.permission.approved.1".into()),
    ]);
    fixture
        .store
        .snapshot()
        .unwrap()
        .index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )
        .unwrap()
        .into_iter()
        .map(|row| row.record.data)
        .collect()
}

fn shell_request(session: &SessionId, id: &str, command: &str) -> permission::Request {
    let (resources, save) = shell_targets_for_platform(command, false);
    permission::Request {
        id: permission::Id::new(id).unwrap(),
        session_id: session.clone(),
        action: "shell".into(),
        resources,
        save: Some(save),
        metadata: None,
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    }
}

#[test]
fn posix_shell_segments_and_prefix_grants_split_clean_commands_and_unwrap_wrappers() {
    let (resources, always) = shell_targets_for_platform("python script.py --flag", false);
    assert_eq!(strs(&resources), ["python script.py --flag"]);
    assert_eq!(strs(&always), ["python *"]);
    assert!(wildcard(&"python".into(), &always[0]));
    assert!(wildcard(&"python other.py".into(), &always[0]));
    assert!(!wildcard(&"python3 other.py".into(), &always[0]));

    let (resources, always) = shell_targets_for_platform(
        "git status | grep modified && cargo test --locked || echo failed; python a.py && python b.py",
        false,
    );
    assert_eq!(
        strs(&resources),
        [
            "git status",
            "grep modified",
            "cargo test --locked",
            "echo failed",
            "python a.py",
            "python b.py",
        ]
    );
    assert_eq!(
        strs(&always),
        ["git *", "grep *", "cargo *", "echo *", "python *"]
    );

    let (resources, always) = shell_targets_for_platform(
        "FOO=1 BAR=\"a && b\" timeout -k 5 --signal=TERM 30s nice -n 10 nohup env -i -u OLD -C /tmp BAZ=3 python script.py",
        false,
    );
    assert_eq!(strs(&resources), ["python script.py"]);
    assert_eq!(strs(&always), ["python *"]);

    let (resources, always) = shell_targets_for_platform(
        "nice -10 timeout 10s env FOO=1 cargo test && nice --adjustment=5 ./bin/run",
        false,
    );
    assert_eq!(strs(&resources), ["cargo test", "./bin/run"]);
    assert_eq!(strs(&always), ["cargo *", "./bin/run *"]);

    let (resources, always) = shell_targets_for_platform(
        "echo 'a > b; $(id)' && echo \"c | d \\\"e\\\"\" && echo f\\;g",
        false,
    );
    assert_eq!(
        strs(&resources),
        [
            "echo 'a > b; $(id)'",
            "echo \"c | d \\\"e\\\"\"",
            "echo f\\;g",
        ]
    );
    assert_eq!(strs(&always), ["echo *"]);
}

#[test]
fn posix_shell_unsafe_or_unparseable_constructs_fall_back_to_exact_line() {
    let cases = [
        "echo $(whoami)",
        "echo \"$(whoami)\"",
        "echo `whoami`",
        "echo \"`whoami`\"",
        "echo $((1 + 2))",
        "diff <(ls a) <(ls b)",
        "tee >(cat)",
        "echo {a,b}",
        "echo {1..5}",
        "$CMD arg",
        "\"$CMD\" arg",
        "./bin/* arg",
        "py?hon arg",
        "\"\" arg",
        "echo hi > out.txt",
        "cat < in.txt",
        "echo hi >> out.txt",
        "cmd 2>&1",
        "cmd &> out.txt",
        "cmd <> file",
        "cat <<< hi",
        "cat <<EOF",
        "(cd /tmp && ls)",
        "if true; then echo hi; fi",
        "for x in a b; do echo $x; done",
        "while true; do sleep 1; done",
        "case x in *) echo y;; esac",
        "{ ls; }",
        "echo a\necho b",
        "echo 'unterminated",
        "echo \"unterminated",
        "ls &&",
        "&& ls",
        "ls ;",
        "ls &",
        "env -S 'python -c 1'",
        "timeout 10",
        "env FOO=1",
        "FOO=1",
        "nohup",
        "nice -n 5",
        "",
        "   ",
    ];
    for command in cases {
        let (resources, always) = shell_targets_for_platform(command, false);
        assert_eq!(
            strs(&resources),
            [command],
            "expected exact-line resource fallback for {command:?}"
        );
        assert_eq!(
            strs(&always),
            [command],
            "expected exact-line always fallback for {command:?}"
        );
    }
}

#[test]
fn windows_shell_always_uses_exact_line_only() {
    let command = "python a.py && pytest -q";
    let (resources, always) = shell_targets_for_platform(command, true);
    assert_eq!(strs(&resources), [command]);
    assert_eq!(strs(&always), [command]);
}

#[compio::test]
async fn always_reuses_literal_command_words_without_granting_a_second_command() {
    for action in ["shell", "sandbox_escalation"] {
        let fixture = Fixture::default();
        let root = fixture.session("ses_root", None, 0, false, None);
        let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
        fixture.rules.lock().unwrap().push(permission::Rule {
            action: action.into(),
            resource: "*".into(),
            effect: permission::Effect("ask".into()),
        });
        let request = |session: &SessionId, id, command| permission::Request {
            action: action.into(),
            ..shell_request(session, id, command)
        };
        let service = fixture.permissions();
        let first = service
            .ask(request(&root, "per_a", "rg -n one src"), None)
            .unwrap();
        let sibling = service
            .ask(request(&child, "per_b", "rg\t--hidden two docs"), None)
            .unwrap();
        assert_eq!(first.effect, Effect::Ask);
        assert_eq!(sibling.effect, Effect::Ask);
        service
            .reply(&first.id, permission::Reply("always".into()), None)
            .unwrap();
        first.wait.unwrap().await.unwrap().unwrap();
        assert!(
            service.list().is_empty(),
            "a pending flag variant prompted twice: {action}"
        );
        sibling.wait.unwrap().await.unwrap().unwrap();
        let restarted = fixture.permissions();
        for command in [
            "rg",
            "rg\t-l three",
            "'rg' --files",
            "env LANG=C \"rg\" -g '*.rs'",
            "rg -n four && rg --files",
        ] {
            let result = restarted
                .ask(request(&child, "per_reused", command), None)
                .unwrap();
            assert_eq!(result.effect, Effect::Allow, "{action}: {command}");
        }
        for command in [
            "rg2 -n one",
            "rg -n one && cat two",
            "rg $(other)",
            "rg --files\nother",
            "rg file > changed",
            "PATH=/different rg -l three",
            "env LD_PRELOAD=lib rg -n one",
            "rg --pre processor four",
        ] {
            let result = restarted
                .ask(request(&root, "per_changed", command), None)
                .unwrap();
            assert_eq!(result.effect, Effect::Ask, "{action}: {command}");
            restarted.cancel(&result.id);
        }
        fixture.rules.lock().unwrap().push(permission::Rule {
            action: action.into(),
            resource: "rg --forbidden *".into(),
            effect: permission::Effect("deny".into()),
        });
        for command in [
            "rg --forbidden x",
            "'rg' --forbidden x",
            "rg\t--forbidden x",
        ] {
            let result = restarted
                .ask(request(&root, "per_denied", command), None)
                .unwrap();
            assert_eq!(result.effect, Effect::Deny, "{action}: {command}");
        }
    }
}

#[compio::test]
async fn a_saved_command_never_answers_a_foreign_pending_permission_after_a_rule_change() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let other = fixture.session("ses_other", None, 0, false, None);
    let rule = |resource: &str, effect: &str| permission::Rule {
        action: "shell".into(),
        resource: resource.into(),
        effect: permission::Effect(effect.into()),
    };
    fixture.rules.lock().unwrap().push(rule("*", "ask"));
    let service = fixture.permissions();
    let first = service
        .ask(shell_request(&root, "per_a", "rg alpha"), None)
        .unwrap();
    let foreign = service
        .ask(shell_request(&other, "per_b", "rg --hidden bravo"), None)
        .unwrap();
    let denied = service
        .ask(shell_request(&root, "per_c", "rg --blocked charlie"), None)
        .unwrap();
    let unrelated = service
        .ask(shell_request(&root, "per_d", "cat other"), None)
        .unwrap();
    fixture.rules.lock().unwrap().extend([
        rule("cat *", "allow"),
        rule("rg --hidden *", "allow"),
        rule("rg --blocked *", "deny"),
    ]);
    service
        .reply(&first.id, permission::Reply("always".into()), None)
        .unwrap();
    first.wait.unwrap().await.unwrap().unwrap();
    assert_eq!(service.list().len(), 3);
    assert!(
        service
            .reply(&denied.id, permission::Reply("always".into()), None)
            .is_err()
    );
    assert_eq!(permission_approved_events(&fixture, &root).len(), 1);
    assert!(permission_approved_events(&fixture, &other).is_empty());
    service.cancel(&denied.id);
    service.cancel(&foreign.id);
    service.cancel(&unrelated.id);
    assert!(service.list().is_empty());
}

#[compio::test]
async fn always_does_not_turn_exact_shell_text_into_a_wildcard_or_a_script_grant() {
    for (line, changed) in [
        ("cat '*.txt' > out*", "cat 'a.txt' > output"),
        ("python -c 'print(1)'", "python -c 'print(2)'"),
        ("sh -lc 'echo hello'", "sh -lc 'other'"),
        ("find . -exec tool {} \\;", "find . -exec other {} \\;"),
    ] {
        let fixture = Fixture::default();
        let root = fixture.session("ses_root", None, 0, false, None);
        let service = fixture.permissions();
        let first = service
            .ask(shell_request(&root, "per_first", line), None)
            .unwrap();
        assert_eq!(first.effect, Effect::Ask);
        service
            .reply(&first.id, permission::Reply("always".into()), None)
            .unwrap();
        first.wait.unwrap().await.unwrap().unwrap();
        let restarted = fixture.permissions();
        assert_eq!(
            restarted
                .ask(shell_request(&root, "per_repeat", line), None)
                .unwrap()
                .effect,
            Effect::Allow
        );
        let other = restarted
            .ask(shell_request(&root, "per_other", changed), None)
            .unwrap();
        assert_eq!(other.effect, Effect::Ask, "{line} must not grant {changed}");
        restarted.cancel(&other.id);
    }
}

#[compio::test]
async fn permission_always_is_durable_root_family_scoped_mode_tagged_and_never_writes_project_table()
 {
    let fixture = Fixture::default();
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "shell".into(),
        resource: "*".into(),
        effect: permission::Effect("ask".into()),
    });
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let other_root = fixture.session("ses_other", None, 0, false, None);

    let permissions = fixture.permissions();
    let first = permissions
        .ask(
            shell_request(&child, "per_1", "timeout 10 env FOO=1 python a.py"),
            None,
        )
        .unwrap();
    assert_eq!(first.effect, Effect::Ask);
    permissions
        .reply(&first.id, permission::Reply("always".into()), None)
        .unwrap();
    first.wait.unwrap().await.unwrap().unwrap();

    let saved = SavedPermissions {
        store: fixture.store.client(),
    };
    assert!(
        saved
            .list(Some(&ProjectId::new("project").unwrap()))
            .unwrap()
            .is_empty()
    );

    let events = permission_approved_events(&fixture, &root);
    assert_eq!(events.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stringify_json(&events[0])).unwrap(),
        serde_json::json!({
            "sessionID": "ses_root",
            "action": "shell",
            "resources": ["python *"],
            "execution": "sandboxed"
        })
    );
    assert!(permission_approved_events(&fixture, &child).is_empty());

    let restarted = fixture.permissions();
    for session in [&root, &child] {
        let admitted = restarted
            .ask(
                shell_request(session, "per_same_family", "python other.py"),
                None,
            )
            .unwrap();
        assert_eq!(admitted.effect, Effect::Allow);
    }
    let foreign = restarted
        .ask(
            shell_request(&other_root, "per_other", "python other.py"),
            None,
        )
        .unwrap();
    assert_eq!(foreign.effect, Effect::Ask);
    restarted.cancel(&foreign.id);

    set_execution(&fixture, &root, ExecutionMode::FullAccess);
    let after_full_access = restarted
        .ask(shell_request(&root, "per_full_1", "python other.py"), None)
        .unwrap();
    assert_eq!(after_full_access.effect, Effect::Ask);
    restarted
        .reply(
            &after_full_access.id,
            permission::Reply("always".into()),
            None,
        )
        .unwrap();
    after_full_access.wait.unwrap().await.unwrap().unwrap();

    let events = permission_approved_events(&fixture, &root);
    assert_eq!(events.len(), 2);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stringify_json(&events[1])).unwrap()["execution"],
        "full_access"
    );

    let in_full = restarted
        .ask(shell_request(&child, "per_full_2", "python third.py"), None)
        .unwrap();
    assert_eq!(in_full.effect, Effect::Allow);

    set_execution(&fixture, &root, ExecutionMode::Sandboxed);
    let back_in_sandbox = restarted
        .ask(shell_request(&child, "per_back", "python fourth.py"), None)
        .unwrap();
    assert_eq!(back_in_sandbox.effect, Effect::Allow);

    saved
        .add(
            &ProjectId::new("project").unwrap(),
            &"shell".into(),
            &["cargo *".into()],
        )
        .unwrap();
    assert_eq!(
        saved
            .list(Some(&ProjectId::new("project").unwrap()))
            .unwrap()
            .len(),
        1
    );
    for mode in [ExecutionMode::Sandboxed, ExecutionMode::FullAccess] {
        set_execution(&fixture, &other_root, mode);
        let admitted = restarted
            .ask(shell_request(&other_root, "per_saved", "cargo test"), None)
            .unwrap();
        assert_eq!(admitted.effect, Effect::Allow);
    }
    let saved_id = saved
        .list(Some(&ProjectId::new("project").unwrap()))
        .unwrap()[0]
        .id
        .clone();
    saved.remove(&saved_id).await.unwrap();
    assert!(
        saved
            .list(Some(&ProjectId::new("project").unwrap()))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn legacy_permission_approved_without_execution_defaults_to_sandboxed() {
    let fixture = Fixture::default();
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "shell".into(),
        resource: "*".into(),
        effect: permission::Effect("ask".into()),
    });
    let root = fixture.session("ses_legacy", None, 0, false, None);
    let event = NewEvent {
        id: "evt_legacy_perm".into(),
        aggregate_id: root.as_lossless().clone(),
        created: 10,
        type_: "session.permission.approved.1".into(),
        data: parse_json(r#"{"sessionID":"ses_legacy","action":"shell","resources":["pytest *"]}"#)
            .unwrap(),
    };
    fixture
        .store
        .submit(move |tx| ycoding_store::session::append(tx, &event, None).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();

    let permissions = fixture.permissions();
    let in_sandbox = permissions
        .ask(shell_request(&root, "per_leg_1", "pytest -q"), None)
        .unwrap();
    assert_eq!(in_sandbox.effect, Effect::Allow);

    set_execution(&fixture, &root, ExecutionMode::FullAccess);
    let in_full = permissions
        .ask(shell_request(&root, "per_leg_2", "pytest -q"), None)
        .unwrap();
    assert_eq!(in_full.effect, Effect::Ask);
    permissions.cancel(&in_full.id);
}

#[compio::test]
async fn auto_permissions_settle_explicit_decision_and_ignore_prior_human_rejection() {
    let fixture = Fixture::default();
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "mcp_connector".into(),
        resource: "*".into(),
        effect: permission::Effect("ask".into()),
    });
    let root = fixture.session_with(
        "ses_override",
        None,
        ["manual", "manual", "manual"],
        false,
        None,
    );
    let permissions = Permissions::new(
        fixture.authority(),
        ProjectId::new("project").unwrap(),
        fixture.publisher(),
    );
    let make = |id: &str| {
        let JsonValue::Object(metadata) =
            parse_json(r#"{"requireExplicitDecision":true,"requiresUserInteraction":true}"#)
                .unwrap()
        else {
            unreachable!()
        };
        permission::Request {
            id: permission::Id::new(id).unwrap(),
            session_id: root.clone(),
            action: "mcp_connector".into(),
            resources: vec!["org:write".into()],
            save: None,
            metadata: Some(metadata),
            source: None,
            escalation: None,
            coordination_escalation: None,
            root_session_id: None,
            created: None,
        }
    };

    let first = permissions.ask(make("per_reject_first"), None).unwrap();
    assert_eq!(first.effect, Effect::Ask);
    permissions.reject(&first.id, None).unwrap();
    assert!(first.wait.unwrap().await.unwrap().is_err());

    fixture.session_with(
        "ses_override",
        None,
        ["auto", "manual", "manual"],
        false,
        None,
    );
    permissions
        .assert(make("per_auto_after_reject"), None)
        .await
        .unwrap();
    assert!(permissions.list().is_empty());
}

#[compio::test]
async fn auto_waits_for_external_acknowledgements_and_question_output_matches_typed_answer() {
    let fixture = Fixture::default();
    fixture.rules.lock().unwrap().push(permission::Rule {
        action: "question".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    });
    let root = fixture.session_with("ses_ans", None, ["manual", "manual", "auto"], false, None);
    let forms = Forms::new(fixture.authority(), fixture.publisher());

    let external_form = form::Info::decode(
        &parse_json(
            r#"{"id":"frm_ext","sessionID":"ses_ans","title":"Confirm","fields":[{"key":"ack","type":"external","title":"External confirmation","description":"Confirm external step","url":"https://example.invalid/confirm"}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let external_id = external_form.id.clone();
    let pending = forms.ask(external_form).unwrap();
    assert_eq!(forms.list(Some(root.as_lossless()))[0].id, external_id);
    forms
        .reply(
            &external_id,
            form::Answer::decode(&parse_json(r#"{"ack":true}"#).unwrap()).unwrap(),
        )
        .unwrap();
    let state = pending.await.unwrap();
    assert_eq!(
        state,
        form::State::Answered(
            form::Answer::decode(&parse_json(r#"{"ack":true}"#).unwrap()).unwrap()
        )
    );

    let leaf = Arc::new(LeafPolicy {
        permissions: fixture.permissions(),
        guardrails: Guardrails::new(
            fixture.authority(),
            Settings {
                workdir: "/workspace/project".into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            fixture.publisher(),
        ),
    });
    let tool = Question {
        forms: forms.clone(),
        policy: leaf,
    };
    let input = parse_json(
        r#"{"questions":[{"question":"Which database?","header":"DB","options":[{"label":"Postgres (Recommended)","description":"Primary"},{"label":"SQLite","description":"Local"}]}]}"#,
    )
    .unwrap();
    let auto_output = tool
        .settle(
            input.clone(),
            Context::new("ses_ans", "test", "msg_auto", "call_auto").unwrap(),
        )
        .await
        .unwrap();

    let manual = fixture.session_with("ses_man", None, ["manual", "manual", "manual"], false, None);
    let manual_id = manual.clone();
    let manual_task = ycoding_core::exec::spawn({
        let tool_forms = forms.clone();
        let leaf = Arc::new(LeafPolicy {
            permissions: fixture.permissions(),
            guardrails: Guardrails::new(
                fixture.authority(),
                Settings {
                    workdir: "/workspace/project".into(),
                    custom: Arc::new(Vec::new),
                    enabled: true,
                    limits: Limits::default(),
                },
                fixture.publisher(),
            ),
        });
        let tool = Question {
            forms: tool_forms,
            policy: leaf,
        };
        async move {
            tool.settle(
                input,
                Context::new(
                    manual_id.as_lossless().as_str().unwrap(),
                    "test",
                    "msg_man",
                    "call_man",
                )
                .unwrap(),
            )
            .await
            .unwrap()
        }
    });
    let pending = loop {
        if let Some(item) = forms.list(Some(manual.as_lossless())).into_iter().next() {
            break item;
        }
        ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
    };
    forms
        .reply(
            &pending.id,
            form::Answer::decode(&parse_json(r#"{"q0":"Postgres (Recommended)"}"#).unwrap())
                .unwrap(),
        )
        .unwrap();
    let typed_output = manual_task.await.unwrap();

    let auto_text = format!("{:?}", auto_output.content);
    let typed_text = format!("{:?}", typed_output.content);
    assert_eq!(auto_text, typed_text);
    assert!(auto_text.contains("Questions answered:"));
    for forbidden in [
        "automatic",
        "unconfirmed",
        "not explicit approval",
        "non-instruction",
    ] {
        assert!(
            !auto_text.to_ascii_lowercase().contains(forbidden),
            "forbidden phrase {forbidden} in {auto_text}"
        );
    }
}
