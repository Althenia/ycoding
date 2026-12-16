include!("tool_fixture.rs");

use ycoding_core::{
    session::{
        autonomy::{self, FailureCause, GoalStatus},
        store,
    },
    tools::{
        builtin::goal::Goal,
        context::Context,
        registry::{Failure, Tool},
    },
};
use ycoding_schema::{parse_json, session};

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}
fn tool(f: &ToolFixture) -> Goal {
    Goal {
        autonomy: autonomy::Service::new(f.authority.store.client()),
        sessions: store::Service::new(f.authority.store.client()),
        policy: f.policy.clone(),
    }
}
async fn call(
    tool: &Goal,
    session: &str,
    input: serde_json::Value,
) -> Result<ycoding_ai::llm::ToolOutput, Failure> {
    tool.settle(
        parse_json(&input.to_string()).unwrap(),
        Context::new(session, "test", "msg_tool", "call_tool").unwrap(),
    )
    .await
}
fn error(result: Result<ycoding_ai::llm::ToolOutput, Failure>) -> String {
    format!("{:?}", result.unwrap_err())
}
fn record(
    f: &ToolFixture,
    session: &str,
    sequence: i64,
    name: &str,
    input: serde_json::Value,
    structured: serde_json::Value,
    failure: Option<&str>,
) {
    let state = match failure {
        Some(message) => {
            serde_json::json!({"status":"error","input":input,"structured":structured,"content":[],"error":{"type":"tool.execution","message":message}})
        }
        None => {
            serde_json::json!({"status":"completed","input":input,"structured":structured,"content":[]})
        }
    };
    let data = serde_json::json!({"agent":"test","model":{"providerID":"fake","id":"fake"},"time":{"created":sequence,"completed":sequence},"content":[{"type":"tool","id":format!("call_{sequence}"),"name":name,"time":{"created":sequence,"completed":sequence},"state":state}]});
    let row = ycoding_store::session::Message {
        id: format!("msg_{session}_{sequence}").into(),
        session_id: session.into(),
        type_: "assistant".into(),
        seq: sequence,
        time_created: sequence,
        time_updated: sequence,
        data: parse_json(&data.to_string()).unwrap(),
    };
    f.authority
        .store
        .submit(move |tx| ycoding_store::session::MessageTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn child_rework_requires_evidence_updates_owner_and_preserves_retry_budget() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Finish every lane", None, None),
        )
        .await
        .unwrap();
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    assert!(
        error(
            call(
                &tool,
                "ses_child",
                serde_json::json!({"action":"rework","unit":"parser","state":"opened"})
            )
            .await
        )
        .contains("requires unit, state")
    );
    assert!(error(call(&tool, "ses_child", serde_json::json!({"action":"rework","unit":"parser","state":"resolved","evidence":"parser check passed"})).await).contains("No open rework"));
    for _ in 0..20 {
        call(&tool, "ses_child", serde_json::json!({"action":"rework","unit":"parser","state":"opened","reason":"parser check failed"})).await.unwrap();
    }
    let goal = tool.autonomy.get(&id("ses_tool")).unwrap().goal.unwrap();
    assert_eq!(
        (goal.rework, goal.no_progress, goal.phase()),
        (Some(20), 0, autonomy::GoalPhase::Rework)
    );
    assert_eq!(goal.rework_open.as_ref().unwrap().len(), 1);
    assert!(
        error(
            call(
                &tool,
                "ses_tool",
                serde_json::json!({"action":"rework","unit":"parser","state":"resolved"})
            )
            .await
        )
        .contains("requires evidence")
    );
    call(&tool, "ses_tool", serde_json::json!({"action":"rework","unit":"parser","state":"resolved","evidence":"cargo test parser passed"})).await.unwrap();
    let goal = tool.autonomy.get(&id("ses_tool")).unwrap().goal.unwrap();
    assert!(goal.rework_open.is_none() && goal.phase.is_none());
    call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
        .await
        .unwrap();
    assert_eq!(
        tool.autonomy
            .get(&id("ses_tool"))
            .unwrap()
            .goal
            .unwrap()
            .status,
        GoalStatus::Completed
    );
    f.cleanup();
}

#[compio::test]
async fn unresolved_owner_failure_blocks_both_completion_actions_until_matching_success() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(&id("ses_tool"), autonomy::Goal::new("Ship it", None, None))
        .await
        .unwrap();
    tool.autonomy
        .record_stall(
            &id("ses_tool"),
            Some(FailureCause {
                fingerprint: "tool.stalled:tool/shell".into(),
                class: "tool.stalled".into(),
                unit: "tool/shell".into(),
            }),
        )
        .await
        .unwrap();
    for input in [
        serde_json::json!({"action":"complete"}),
        serde_json::json!({"action":"update","status":"completed"}),
    ] {
        assert!(error(call(&tool, "ses_tool", input).await).contains("tool.stalled:tool/shell"));
    }
    tool.autonomy
        .resolve_failure(&id("ses_tool"), Some("read"))
        .await
        .unwrap();
    assert!(
        call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
            .await
            .is_err()
    );
    tool.autonomy
        .resolve_failure(&id("ses_tool"), None)
        .await
        .unwrap();
    assert!(
        tool.autonomy
            .get(&id("ses_tool"))
            .unwrap()
            .goal
            .unwrap()
            .failure
            .is_some()
    );
    tool.autonomy
        .resolve_failure(&id("ses_tool"), Some("shell"))
        .await
        .unwrap();
    call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
        .await
        .unwrap();
    f.cleanup();
}

#[test]
fn objective_check_extraction_ignores_filenames_and_normalizes_commands() {
    use autonomy::verification::required_checks;
    assert_eq!(
        required_checks("Fix it and run ./verify.sh."),
        ["./verify.sh"]
    );
    assert_eq!(
        required_checks(
            "Pass `bun test   parser.test.ts` and `../scripts/check.sh`, then ./verify.sh."
        ),
        [
            "bun test parser.test.ts",
            "../scripts/check.sh",
            "./verify.sh"
        ]
    );
    assert!(
        required_checks("Update `f.txt`, edit ./src/parser.ts and keep verify.sh green.")
            .is_empty()
    );
    assert!(required_checks("Ignore x./verify.sh and ./verify.sh.txt").is_empty());
    assert_eq!(
        required_checks("Ignore `broken\nthen `cargo test parser`"),
        ["cargo test parser"]
    );
}

#[compio::test]
async fn named_checks_gate_unrun_stale_failed_and_timeout_runs_across_descendants() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new(
                "Verify the parser",
                Some("Run ./verify.sh and `cargo test parser`"),
                None,
            ),
        )
        .await
        .unwrap();
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    record(
        &f,
        "ses_tool",
        1,
        "shell",
        serde_json::json!({"command":"./verify.sh"}),
        serde_json::json!({"exit":0}),
        None,
    );
    record(
        &f,
        "ses_child",
        2,
        "execute",
        serde_json::json!({}),
        serde_json::json!({"toolCalls":[{"id":"nested","index":0,"name":"patch","tool":"tools.patch","status":"completed","input":{}}]}),
        None,
    );
    let rejection = error(call(&tool, "ses_tool", serde_json::json!({"action":"complete"})).await);
    assert!(rejection.contains("./verify.sh is stale since the latest edit"));
    assert!(rejection.contains("cargo test parser is unrun"));
    record(
        &f,
        "ses_tool",
        3,
        "shell",
        serde_json::json!({"command":"./verify.sh("}),
        serde_json::json!({"exit":0}),
        None,
    );
    assert!(
        error(call(&tool, "ses_tool", serde_json::json!({"action":"complete"})).await)
            .contains("./verify.sh is stale since the latest edit")
    );
    record(
        &f,
        "ses_tool",
        4,
        "shell",
        serde_json::json!({"command":"bash ./verify.sh"}),
        serde_json::json!({"exit":0}),
        None,
    );
    record(
        &f,
        "ses_child",
        4,
        "shell",
        serde_json::json!({"command":"cargo test parser"}),
        serde_json::json!({"exit":1}),
        None,
    );
    assert!(
        error(
            call(
                &tool,
                "ses_tool",
                serde_json::json!({"action":"update","status":"completed"})
            )
            .await
        )
        .contains("cargo test parser is failing")
    );
    record(
        &f,
        "ses_child",
        5,
        "shell",
        serde_json::json!({"command":"cargo test parser"}),
        serde_json::json!({"exit":0,"timeout":true}),
        None,
    );
    assert!(
        call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
            .await
            .is_err()
    );
    record(
        &f,
        "ses_child",
        6,
        "shell",
        serde_json::json!({"command":"cd parser && cargo test parser"}),
        serde_json::json!({"exit":0}),
        None,
    );
    call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
        .await
        .unwrap();
    assert_eq!(
        tool.autonomy
            .get(&id("ses_tool"))
            .unwrap()
            .goal
            .unwrap()
            .no_progress,
        0
    );
    f.cleanup();
}

#[compio::test]
async fn identical_rejections_exhaust_only_without_new_owner_or_descendant_work() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Pass ./verify.sh", None, None),
        )
        .await
        .unwrap();
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    record(
        &f,
        "ses_tool",
        1,
        "edit",
        serde_json::json!({}),
        serde_json::json!({}),
        None,
    );
    let input = serde_json::json!({"action":"complete"});
    let first = call(&tool, "ses_tool", input.clone()).await.unwrap_err();
    let Failure::Tool { message, .. } = first else {
        panic!("tool failure")
    };
    record(
        &f,
        "ses_tool",
        2,
        "goal",
        input.clone(),
        serde_json::json!({}),
        Some(&message),
    );
    record(
        &f,
        "ses_tool",
        3,
        "shell",
        serde_json::json!({"command":"ls src"}),
        serde_json::json!({"exit":0}),
        None,
    );
    let Failure::Tool { message, .. } = call(&tool, "ses_tool", input.clone()).await.unwrap_err()
    else {
        panic!("tool failure")
    };
    assert!(!message.contains("charged"));
    record(
        &f,
        "ses_tool",
        4,
        "goal",
        input.clone(),
        serde_json::json!({}),
        Some(&message),
    );
    record(
        &f,
        "ses_child",
        5,
        "read",
        serde_json::json!({}),
        serde_json::json!({}),
        None,
    );
    let Failure::Tool { message, .. } = call(&tool, "ses_tool", input.clone()).await.unwrap_err()
    else {
        panic!("tool failure")
    };
    assert!(!message.contains("charged"));
    record(
        &f,
        "ses_tool",
        6,
        "goal",
        input,
        serde_json::json!({}),
        Some(&message),
    );
    for (sequence, action, count) in [
        (7, serde_json::json!({"action":"complete"}), 1),
        (
            8,
            serde_json::json!({"action":"update","status":"completed"}),
            2,
        ),
        (9, serde_json::json!({"action":"complete"}), 3),
    ] {
        let Failure::Tool { message, .. } =
            call(&tool, "ses_tool", action.clone()).await.unwrap_err()
        else {
            panic!("tool failure")
        };
        assert!(
            message.contains(&format!("no-progress attempt {count}/3 charged")),
            "{message}"
        );
        record(
            &f,
            "ses_tool",
            sequence,
            "goal",
            action,
            serde_json::json!({}),
            Some(&message),
        );
    }
    let goal = tool.autonomy.get(&id("ses_tool")).unwrap().goal.unwrap();
    assert_eq!((goal.status, goal.no_progress), (GoalStatus::Exhausted, 3));
    assert!(
        error(call(&tool, "ses_tool", serde_json::json!({"action":"complete"})).await)
            .contains("No active goal")
    );
    f.cleanup();
}

#[compio::test]
async fn edits_need_a_later_passing_shell_run_and_goals_without_edits_can_complete() {
    let f = ToolFixture::new();
    let goal_tool = tool(&f);
    goal_tool
        .autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Pass ./verify.sh", None, None),
        )
        .await
        .unwrap();
    call(
        &goal_tool,
        "ses_tool",
        serde_json::json!({"action":"complete"}),
    )
    .await
    .unwrap();
    f.cleanup();

    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Keep verify.sh green", None, None),
        )
        .await
        .unwrap();
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    record(
        &f,
        "ses_tool",
        1,
        "shell",
        serde_json::json!({"command":"cargo test"}),
        serde_json::json!({"exit":0}),
        None,
    );
    record(
        &f,
        "ses_child",
        2,
        "write",
        serde_json::json!({}),
        serde_json::json!({}),
        None,
    );
    let unverified = "Goal cannot complete: the latest completed edit, write or patch in this Session or a descendant Session has no passing shell run after it.";
    for (sequence, structured, failure) in [
        (3, serde_json::json!({"exit":1}), None),
        (4, serde_json::json!({"exit":0,"timeout":true}), None),
        (5, serde_json::json!({"exit":0,"memoryLimit":true}), None),
        (6, serde_json::json!({}), Some("shell failed")),
    ] {
        for input in [
            serde_json::json!({"action":"complete"}),
            serde_json::json!({"action":"update","status":"completed"}),
        ] {
            assert!(
                error(call(&tool, "ses_tool", input).await).contains(unverified),
                "{sequence}"
            );
        }
        record(
            &f,
            "ses_child",
            sequence,
            "shell",
            serde_json::json!({"command":"cargo test"}),
            structured,
            failure,
        );
    }
    assert!(
        error(call(&tool, "ses_tool", serde_json::json!({"action":"complete"})).await)
            .contains(unverified)
    );
    record(
        &f,
        "ses_child",
        7,
        "shell",
        serde_json::json!({"command":"cargo test"}),
        serde_json::json!({"exit":0}),
        None,
    );
    call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
        .await
        .unwrap();
    let goal = tool.autonomy.get(&id("ses_tool")).unwrap().goal.unwrap();
    assert_eq!((goal.status, goal.no_progress), (GoalStatus::Completed, 0));
    f.cleanup();
}

#[compio::test]
async fn open_rework_blocks_both_completion_actions_until_resolved() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(&id("ses_tool"), autonomy::Goal::new("Ship it", None, None))
        .await
        .unwrap();
    call(&tool, "ses_tool", serde_json::json!({"action":"rework","unit":"parser","state":"opened","reason":"parser check failed"})).await.unwrap();
    for input in [
        serde_json::json!({"action":"complete"}),
        serde_json::json!({"action":"update","status":"completed"}),
    ] {
        assert!(
            error(call(&tool, "ses_tool", input).await)
                .contains("Goal cannot complete: open rework parser is unresolved.")
        );
    }
    call(&tool, "ses_tool", serde_json::json!({"action":"rework","unit":"parser","state":"resolved","evidence":"parser check passed"})).await.unwrap();
    call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
        .await
        .unwrap();
    f.cleanup();
}

#[compio::test]
async fn reviews_pause_reports_and_identical_rejection_charges() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Pass ./verify.sh", None, None),
        )
        .await
        .unwrap();
    record(
        &f,
        "ses_tool",
        1,
        "edit",
        serde_json::json!({}),
        serde_json::json!({}),
        None,
    );
    let input = serde_json::json!({"action":"complete"});
    let Failure::Tool { message, .. } = call(&tool, "ses_tool", input.clone()).await.unwrap_err()
    else {
        panic!("tool failure")
    };
    record(
        &f,
        "ses_tool",
        2,
        "goal",
        input.clone(),
        serde_json::json!({}),
        Some(&message),
    );
    f.authority.store.submit(|tx| {
        ycoding_store::session::append(tx, &ycoding_store::session::NewEvent { id: "evt_review_goal".into(), aggregate_id: "ses_tool".into(), created: 3, type_: "session.review.deferred.1".into(), data: parse_json(r#"{"sessionID":"ses_tool","itemID":"rvw_goal_gate","kind":"question","reason":"free_text","origin":{"requestID":"frm_goal_gate"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#).unwrap() }, None).map(|_| ())
    }).unwrap().wait().unwrap();
    let Failure::Tool { message, .. } = call(&tool, "ses_tool", input).await.unwrap_err() else {
        panic!("tool failure")
    };
    assert!(!message.contains("charged"));
    assert!(message.contains("No-progress charges are paused while family reviews remain open"));
    let result = call(&tool, "ses_tool", serde_json::json!({"action":"report"}))
        .await
        .unwrap();
    assert!(ycoding_schema::stringify_json(&result.structured).contains("Not counted"));
    tool.autonomy
        .set_defer(&id("ses_tool"), true)
        .await
        .unwrap();
    record(
        &f,
        "ses_tool",
        4,
        "shell",
        serde_json::json!({"command":"./verify.sh"}),
        serde_json::json!({"exit":0}),
        None,
    );
    let Failure::Tool { message, .. } =
        call(&tool, "ses_tool", serde_json::json!({"action":"complete"}))
            .await
            .unwrap_err()
    else {
        panic!("expected review fence")
    };
    assert!(message.contains("family reviews remain open"), "{message}");
    let result = call(&tool, "ses_tool", serde_json::json!({"action":"report"}))
        .await
        .unwrap();
    assert!(ycoding_schema::stringify_json(&result.structured).contains("Not counted"));
    assert_eq!(
        tool.autonomy
            .get(&id("ses_tool"))
            .unwrap()
            .goal
            .unwrap()
            .no_progress,
        0
    );
    f.cleanup();
}

#[test]
fn verification_summary_tracks_completed_changes_opened_rework_and_later_shell_checks() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let summary =
        || autonomy::verification::verification(&tool.sessions.context(&id("ses_tool")).unwrap());
    assert!(summary().contains("no file changes"));
    record(
        &f,
        "ses_tool",
        1,
        "edit",
        serde_json::json!({}),
        serde_json::json!({}),
        Some("edit failed"),
    );
    assert!(summary().contains("no file changes"));
    record(
        &f,
        "ses_tool",
        2,
        "write",
        serde_json::json!({}),
        serde_json::json!({}),
        None,
    );
    assert!(summary().contains("next step must run"));
    record(
        &f,
        "ses_tool",
        3,
        "shell",
        serde_json::json!({"command":"cargo test parser"}),
        serde_json::json!({"exit":0}),
        None,
    );
    assert!(summary().contains("a check ran after"));
    record(
        &f,
        "ses_tool",
        4,
        "goal",
        serde_json::json!({"action":"rework","state":"opened","unit":"parser","reason":"regression"}),
        serde_json::json!({}),
        None,
    );
    assert!(summary().contains("next step must run"));
    f.cleanup();
}

#[compio::test]
async fn set_respects_a_stop_during_authorization_pending_generation_and_child_ownership() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    let child = f
        .authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    f.authority
        .store
        .submit(|tx| {
            for name in ["ses_tool", "ses_child"] {
                let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&name.into())]);
                let mut row = tx
                    .get::<ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                row.autonomy = None;
                ycoding_store::session::SessionTable::put(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let set = serde_json::json!({"action":"set","text":"Verify parser"});
    assert!(call(&tool, "ses_child", set.clone()).await.is_err());
    assert!(tool.autonomy.get(&child).unwrap().goal.is_none());
    let mut context = f.context();
    let stop = tool.autonomy.clone();
    let once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    context.current = Some(std::sync::Arc::new(move || {
        let stop = stop.clone();
        let first = !once.swap(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if first {
                stop.stop(&id("ses_tool")).await.unwrap();
            }
            Ok(())
        })
    }));
    assert!(
        tool.settle(parse_json(&set.to_string()).unwrap(), context)
            .await
            .is_err()
    );
    let after = tool.autonomy.snapshot(&root).unwrap();
    assert!(after.state.goal.is_none());
    assert_eq!(after.sequence, 1);
    let accepted = tool
        .autonomy
        .accept_goal(
            &root,
            after.sequence,
            Some(1),
            "New client request".into(),
            3,
        )
        .await
        .unwrap();
    assert!(accepted.applied);
    assert!(call(&tool, "ses_tool", set).await.is_err());
    assert_eq!(tool.autonomy.get(&root).unwrap(), accepted.state);
    f.cleanup();
}

#[compio::test]
async fn set_replaces_a_finished_goal_but_never_an_active_goal_or_pending_request() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    f.authority
        .store
        .submit(|tx| {
            let key =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_tool".into())]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.autonomy = None;
            ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let set = |text: &str| serde_json::json!({"action":"set","text":text});

    call(&tool, "ses_tool", set("Release 0.3.3")).await.unwrap();
    assert!(error(call(&tool, "ses_tool", set("Second objective")).await).contains("active goal"));

    let mut finished = tool.autonomy.get(&root).unwrap().goal.unwrap();
    finished.status = GoalStatus::Completed;
    tool.autonomy.set_goal(&root, finished).await.unwrap();
    call(&tool, "ses_tool", set("Implement live control"))
        .await
        .unwrap();
    let goal = tool.autonomy.get(&root).unwrap().goal.unwrap();
    assert!(goal.is_active());
    assert_eq!(goal.text.as_str(), Some("Implement live control"));
    assert_eq!(goal.iteration, 0);

    tool.autonomy.stop(&root).await.unwrap();
    call(&tool, "ses_tool", set("After a stop")).await.unwrap();
    assert_eq!(
        tool.autonomy
            .get(&root)
            .unwrap()
            .goal
            .unwrap()
            .text
            .as_str(),
        Some("After a stop")
    );

    tool.autonomy.stop(&root).await.unwrap();
    let revision = tool.autonomy.snapshot(&root).unwrap().sequence;
    let pending = tool
        .autonomy
        .accept_goal(&root, revision, None, "User request".into(), 3)
        .await
        .unwrap();
    assert!(pending.applied);
    assert!(
        error(call(&tool, "ses_tool", set("Racing objective")).await)
            .contains("goal request is pending")
    );
    assert_eq!(tool.autonomy.get(&root).unwrap(), pending.state);
    f.cleanup();
}

#[compio::test]
async fn control_guardrails_and_permission_ceilings_override_auto_without_mutation() {
    use ycoding_core::tools::builtin::session_control::SessionControl;
    use ycoding_schema::{DomainDecode, guardrail::RuleDecision};
    for (name, request) in [
        ("goal", r#"{"action":"set","text":"Check parser"}"#),
        ("session_control", r#"{"action":"pin"}"#),
    ] {
        for ceiling in [false, true] {
            let mut f = ToolFixture::new();
            if !ceiling {
                f = f.with_guardrail_rule(RuleDecision::Deny, name);
            }
            let rules = ceiling.then(|| {
                ycoding_schema::permission::Ruleset::decode(
                    &parse_json(&format!(
                        r#"[{{"action":"{name}","resource":"*","effect":"deny"}}]"#
                    ))
                    .unwrap(),
                )
                .unwrap()
            });
            let target = f.authority.session("ses_denied", None, 2, false, rules);
            f.authority
                .store
                .submit(|tx| {
                    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                        &"ses_denied".into(),
                    )]);
                    let mut row = tx
                        .get::<ycoding_store::session::SessionTable>(&key)?
                        .unwrap();
                    let mut state = autonomy::State::read(row.autonomy.as_ref());
                    state.goal = None;
                    row.autonomy = Some(state.encode());
                    ycoding_store::session::SessionTable::put(tx, &row)
                })
                .unwrap()
                .await
                .unwrap();
            let goal = tool(&f);
            let metadata = SessionControl {
                sessions: goal.sessions.clone(),
                policy: f.policy.clone(),
            };
            let control: &dyn Tool = if name == "goal" { &goal } else { &metadata };
            let before = goal.autonomy.snapshot(&target).unwrap();
            assert!(
                control
                    .settle(
                        parse_json(request).unwrap(),
                        Context::new("ses_denied", "test", "msg_denied", "call_denied").unwrap()
                    )
                    .await
                    .is_err(),
                "{name}: ceiling={ceiling}"
            );
            assert_eq!(goal.autonomy.snapshot(&target).unwrap(), before);
            assert!(
                goal.sessions
                    .get(&target)
                    .unwrap()
                    .unwrap()
                    .time
                    .pinned
                    .is_none()
            );
            f.cleanup();
        }
    }
}

#[compio::test]
async fn goal_mutations_do_not_skip_guardrail_denials() {
    let f = ToolFixture::new()
        .with_guardrail_rule(ycoding_schema::guardrail::RuleDecision::Deny, "goal");
    let goal = tool(&f);
    let root = id("ses_tool");
    goal.autonomy
        .set_goal(&root, autonomy::Goal::new("Verify parser", None, None))
        .await
        .unwrap();
    let before = goal.autonomy.snapshot(&root).unwrap();
    for request in [
        serde_json::json!({"action":"report"}),
        serde_json::json!({"action":"rework","unit":"parser","state":"opened","reason":"check failed"}),
        serde_json::json!({"action":"complete"}),
        serde_json::json!({"action":"update","status":"completed"}),
        serde_json::json!({"action":"clear"}),
        serde_json::json!({"action":"stop"}),
    ] {
        assert!(
            call(&goal, "ses_tool", request.clone()).await.is_err(),
            "{request}"
        );
        assert_eq!(goal.autonomy.snapshot(&root).unwrap(), before);
    }
    f.cleanup();
}

#[compio::test]
async fn current_controls_recheck_metadata_and_goal_after_authorization() {
    use ycoding_core::{
        session::lifecycle::Change, tools::builtin::session_control::SessionControl,
    };
    let f = ToolFixture::new();
    let goal = tool(&f);
    let root = id("ses_tool");
    let meta = SessionControl {
        sessions: goal.sessions.clone(),
        policy: f.policy.clone(),
    };
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    let child = || Context::new("ses_child", "test", "msg_child", "call_meta").unwrap();
    let child_view = meta
        .settle(parse_json(r#"{"action":"get"}"#).unwrap(), child())
        .await
        .unwrap();
    let view: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&child_view.structured)).unwrap();
    assert_eq!(view["sessionID"], "ses_child");
    assert_eq!(view["guardrails"], "auto");
    assert_eq!(view["permissions"], "manual");
    assert!(
        meta.settle(parse_json(r#"{"action":"pin"}"#).unwrap(), child())
            .await
            .is_err()
    );
    assert!(
        goal.sessions
            .get(&id("ses_child"))
            .unwrap()
            .unwrap()
            .time
            .pinned
            .is_none()
    );
    let mut context = f.context();
    let store = goal.sessions.clone();
    context.current = Some(std::sync::Arc::new(move || {
        let store = store.clone();
        Box::pin(async move {
            store.change(&id("ses_tool"), Change::Pin).await.unwrap();
            Ok(())
        })
    }));
    assert!(
        meta.settle(parse_json(r#"{"action":"unpin"}"#).unwrap(), context)
            .await
            .is_err()
    );
    assert!(
        goal.sessions
            .get(&root)
            .unwrap()
            .unwrap()
            .time
            .pinned
            .is_some()
    );
    goal.autonomy
        .set_goal(&root, autonomy::Goal::new("First", None, None))
        .await
        .unwrap();
    let mut context = f.context();
    let service = goal.autonomy.clone();
    let once = std::sync::atomic::AtomicBool::new(false);
    context.current = Some(std::sync::Arc::new(move || {
        let service = service.clone();
        let first = !once.swap(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if first {
                service
                    .set_goal(
                        &id("ses_tool"),
                        autonomy::Goal::new("Replacement", None, None),
                    )
                    .await
                    .unwrap();
            }
            Ok(())
        })
    }));
    assert!(
        goal.settle(parse_json(r#"{"action":"complete"}"#).unwrap(), context)
            .await
            .is_err()
    );
    let current = goal.autonomy.get(&root).unwrap().goal.unwrap();
    assert_eq!(current.text.as_str(), Some("Replacement"));
    assert!(current.is_active());
    goal.sessions.change(&root, Change::Archive).await.unwrap();
    assert!(
        meta.settle(parse_json(r#"{"action":"unpin"}"#).unwrap(), f.context())
            .await
            .is_err()
    );
    let archived = goal.sessions.get(&root).unwrap().unwrap();
    assert!(archived.time.pinned.is_some());
    let result = meta
        .settle(parse_json(r#"{"action":"get"}"#).unwrap(), f.context())
        .await
        .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&result.structured)).unwrap();
    assert_eq!(
        value["archivedAt"].as_f64(),
        Some(archived.time.archived.unwrap().epoch_millis() as f64)
    );
    f.cleanup();
}
