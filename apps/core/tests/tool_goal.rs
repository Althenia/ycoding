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
        jobs: Default::default(),
        active: std::sync::Arc::new(Vec::new),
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
async fn a_skipped_or_printed_check_never_clears_the_goal_after_an_edit() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(
            &id("ses_tool"),
            autonomy::Goal::new("Run `cargo test`", None, None),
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
    for (index, command) in [
        "true || cargo test",
        "echo ok # && cargo test",
        "exit 0; cargo test",
        "cargo test | cat",
        "cargo test; echo done",
    ]
    .iter()
    .enumerate()
    {
        record(
            &f,
            "ses_tool",
            2 + index as i64,
            "shell",
            serde_json::json!({"command":command}),
            serde_json::json!({"exit":0}),
            None,
        );
        let rejection = error(call(&tool, "ses_tool", act("complete")).await);
        assert!(
            rejection.contains("cargo test is unrun"),
            "{command}: {rejection}"
        );
    }
    record(
        &f,
        "ses_tool",
        10,
        "shell",
        serde_json::json!({"command":"cd parser && cargo test --locked"}),
        serde_json::json!({"exit":0}),
        None,
    );
    call(&tool, "ses_tool", act("complete")).await.unwrap();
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

fn notices(f: &ToolFixture, session: &str) -> Vec<String> {
    f.authority
        .store
        .client()
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::session::PendingTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            100,
        )
        .unwrap()
        .into_iter()
        .filter(|row| row.session_id == session.into())
        .map(|row| ycoding_schema::stringify_json(&row.data))
        .collect()
}
async fn blank(f: &ToolFixture, sessions: &'static [&'static str]) {
    f.authority
        .store
        .submit(move |tx| {
            for name in sessions {
                let key =
                    ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&(*name).into())]);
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
}
async fn said(tool: &Goal, session: &str, input: serde_json::Value) -> serde_json::Value {
    let output = call(tool, session, input).await.unwrap();
    serde_json::from_str(&ycoding_schema::stringify_json(&output.structured)).unwrap()
}
fn set(text: &str) -> serde_json::Value {
    serde_json::json!({"action":"set","text":text})
}
fn act(action: &str) -> serde_json::Value {
    serde_json::json!({"action":action})
}

#[compio::test]
async fn set_replaces_an_active_goal_once_and_shows_the_old_objective() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;

    call(&tool, "ses_tool", set("Release 0.3.3")).await.unwrap();
    assert!(notices(&f, "ses_tool").is_empty());
    tool.autonomy.advance(&root).await.unwrap();
    let revision = tool.autonomy.snapshot(&root).unwrap().sequence;
    call(&tool, "ses_tool", set("  Release 0.3.3 "))
        .await
        .unwrap();
    assert_eq!(tool.autonomy.snapshot(&root).unwrap().sequence, revision);

    call(&tool, "ses_tool", set("Second objective"))
        .await
        .unwrap();
    let goal = tool.autonomy.get(&root).unwrap().goal.unwrap();
    assert_eq!(goal.text.as_str(), Some("Second objective"));
    assert_eq!((goal.status, goal.iteration), (GoalStatus::Active, 0));
    let shown = notices(&f, "ses_tool");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].contains("Goal · replaced") && shown[0].contains("Release 0.3.3"));
    f.cleanup();
}

#[compio::test]
async fn update_changes_the_goal_and_keeps_counters_open_rework_and_named_checks() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;
    call(&tool, "ses_tool", set("Fix parser and pass ./verify.sh"))
        .await
        .unwrap();
    tool.autonomy.advance(&root).await.unwrap();
    call(&tool, "ses_tool", act("report")).await.unwrap();
    call(&tool, "ses_tool", serde_json::json!({"action":"rework","unit":"parser","state":"opened","reason":"check failed"})).await.unwrap();

    let update =
        serde_json::json!({"action":"update","text":"Fix the parser and lexer","maxNoProgress":5});
    call(&tool, "ses_tool", update.clone()).await.unwrap();
    let goal = tool.autonomy.get(&root).unwrap().goal.unwrap();
    assert_eq!(goal.text.as_str(), Some("Fix the parser and lexer"));
    assert_eq!(
        (
            goal.status,
            goal.iteration,
            goal.no_progress,
            goal.max_no_progress,
            goal.rework
        ),
        (GoalStatus::Active, 1, 1, 5, Some(1))
    );
    assert_eq!(goal.rework_open.as_ref().unwrap().len(), 1);
    assert_eq!(
        autonomy::verification::required_checks(goal.raw_text.as_ref().unwrap().as_str().unwrap()),
        ["./verify.sh"]
    );
    let revision = tool.autonomy.snapshot(&root).unwrap().sequence;
    call(&tool, "ses_tool", update).await.unwrap();
    assert_eq!(tool.autonomy.snapshot(&root).unwrap().sequence, revision);
    let shown = notices(&f, "ses_tool");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].contains("Goal · updated") && shown[0].contains("Fix parser and pass ./verify.sh")
    );

    call(
        &tool,
        "ses_tool",
        serde_json::json!({"action":"update","maxNoProgress":7}),
    )
    .await
    .unwrap();
    let goal = tool.autonomy.get(&root).unwrap().goal.unwrap();
    assert_eq!(
        (
            goal.max_no_progress,
            goal.no_progress,
            notices(&f, "ses_tool").len()
        ),
        (7, 1, 1)
    );
    assert!(
        call(
            &tool,
            "ses_tool",
            serde_json::json!({"action":"update","text":"x","status":"completed"})
        )
        .await
        .is_err()
    );
    f.cleanup();
}

#[compio::test]
async fn stop_keeps_and_clear_removes_the_goal_and_repeats_change_nothing() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;
    let revision = tool.autonomy.snapshot(&root).unwrap().sequence;
    call(&tool, "ses_tool", act("clear")).await.unwrap();
    call(&tool, "ses_tool", act("stop")).await.unwrap();
    assert_eq!(tool.autonomy.snapshot(&root).unwrap().sequence, revision);

    call(&tool, "ses_tool", set("Verify parser")).await.unwrap();
    for request in [
        act("stop"),
        act("stop"),
        serde_json::json!({"action":"update","status":"stopped"}),
    ] {
        call(&tool, "ses_tool", request).await.unwrap();
        assert_eq!(
            tool.autonomy.get(&root).unwrap().goal.unwrap().status,
            GoalStatus::Stopped
        );
    }
    let stopped = tool.autonomy.snapshot(&root).unwrap().sequence;
    assert_eq!(stopped, revision + 2);
    call(
        &tool,
        "ses_tool",
        serde_json::json!({"action":"update","status":"active"}),
    )
    .await
    .unwrap();
    assert!(tool.autonomy.get(&root).unwrap().goal.unwrap().is_active());

    call(&tool, "ses_tool", act("clear")).await.unwrap();
    assert!(tool.autonomy.get(&root).unwrap().goal.is_none());
    let shown = said(&tool, "ses_tool", act("get")).await;
    assert!(shown.get("goal").is_none(), "{shown}");
    let cleared = tool.autonomy.snapshot(&root).unwrap().sequence;
    call(&tool, "ses_tool", act("clear")).await.unwrap();
    assert_eq!(tool.autonomy.snapshot(&root).unwrap().sequence, cleared);
    let history = notices(&f, "ses_tool");
    assert_eq!(history.len(), 1, "{history:?}");
    assert!(history[0].contains("Goal · cleared") && history[0].contains("Verify parser"));

    call(
        &tool,
        "ses_tool",
        serde_json::json!({"action":"update","text":"Made by update"}),
    )
    .await
    .unwrap();
    assert!(tool.autonomy.get(&root).unwrap().goal.unwrap().is_active());
    f.cleanup();
}

#[compio::test]
async fn a_pending_user_goal_request_refuses_set_update_stop_and_clear() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;
    call(&tool, "ses_tool", set("Mine")).await.unwrap();
    let revision = tool.autonomy.snapshot(&root).unwrap().sequence;
    let pending = tool
        .autonomy
        .accept_goal(&root, revision, None, "User request".into(), 3)
        .await
        .unwrap();
    assert!(pending.applied);
    for request in [
        set("Racing objective"),
        set("Mine"),
        serde_json::json!({"action":"update","text":"Racing"}),
        serde_json::json!({"action":"update","status":"stopped"}),
        act("stop"),
        act("clear"),
    ] {
        let refusal = error(call(&tool, "ses_tool", request.clone()).await);
        assert!(
            refusal.contains("/goal request from the user is still pending"),
            "{request}: {refusal}"
        );
        assert!(refusal.contains("settled"), "{refusal}");
        assert_eq!(tool.autonomy.get(&root).unwrap(), pending.state);
    }
    f.cleanup();
}

#[compio::test]
async fn a_stop_during_authorization_is_not_overwritten_by_set() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;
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
        tool.settle(
            parse_json(&set("Verify parser").to_string()).unwrap(),
            context
        )
        .await
        .is_err()
    );
    let after = tool.autonomy.snapshot(&root).unwrap();
    assert!(after.state.goal.is_none());
    assert_eq!(after.sequence, 1);
    f.cleanup();
}

#[compio::test]
async fn every_session_manages_its_own_goal_and_leaves_its_parent_goal_alone() {
    use ycoding_core::session::lifecycle::Change;
    let f = ToolFixture::new();
    let tool = tool(&f);
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    f.authority
        .session("ses_grandchild", Some("ses_child"), 0, false, None);
    f.authority.session("ses_archived", None, 2, false, None);
    blank(
        &f,
        &["ses_tool", "ses_child", "ses_grandchild", "ses_archived"],
    )
    .await;
    tool.sessions
        .change(&id("ses_archived"), Change::Archive)
        .await
        .unwrap();
    call(&tool, "ses_tool", set("Parent objective"))
        .await
        .unwrap();
    let parent = tool.autonomy.snapshot(&id("ses_tool")).unwrap();

    let shown = said(&tool, "ses_child", act("get")).await;
    assert_eq!(shown["owner"], "ses_tool");
    assert_eq!(shown["goal"]["text"], "Parent objective");
    assert!(
        shown["message"].as_str().unwrap().contains("ses_tool"),
        "{shown}"
    );
    assert!(error(call(&tool, "ses_child", act("complete")).await).contains("No active goal"));
    assert!(error(call(&tool, "ses_child", act("report")).await).contains("No active goal"));

    for session in ["ses_child", "ses_grandchild", "ses_archived"] {
        call(&tool, session, set("Own objective")).await.unwrap();
        call(
            &tool,
            session,
            serde_json::json!({"action":"update","text":"Narrower objective"}),
        )
        .await
        .unwrap();
        let shown = said(&tool, session, act("get")).await;
        assert_eq!(shown["goal"]["text"], "Narrower objective", "{session}");
        assert!(shown.get("owner").is_none(), "{shown}");
        call(&tool, session, act("stop")).await.unwrap();
        call(&tool, session, set("Another objective"))
            .await
            .unwrap();
        call(&tool, session, act("complete")).await.unwrap();
        call(&tool, session, set("After completion")).await.unwrap();
        call(&tool, session, act("clear")).await.unwrap();
        assert!(
            tool.autonomy.get(&id(session)).unwrap().goal.is_none(),
            "{session}"
        );
        assert_eq!(
            tool.autonomy.snapshot(&id("ses_tool")).unwrap(),
            parent,
            "{session}"
        );
    }
    f.cleanup();
}

#[compio::test]
async fn rework_from_a_child_with_its_own_goal_still_gates_the_parent() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    f.authority
        .session("ses_child", Some("ses_tool"), 0, false, None);
    blank(&f, &["ses_tool", "ses_child"]).await;
    call(&tool, "ses_tool", set("Parent objective"))
        .await
        .unwrap();
    call(&tool, "ses_child", set("Child objective"))
        .await
        .unwrap();
    call(&tool, "ses_child", serde_json::json!({"action":"rework","unit":"parser","state":"opened","reason":"check failed"})).await.unwrap();
    for session in ["ses_child", "ses_tool"] {
        assert!(
            error(call(&tool, session, act("complete")).await).contains("open rework parser"),
            "{session}"
        );
    }
    call(&tool, "ses_child", act("clear")).await.unwrap();
    assert!(error(call(&tool, "ses_tool", act("complete")).await).contains("open rework parser"));
    call(&tool, "ses_child", serde_json::json!({"action":"rework","unit":"parser","state":"resolved","evidence":"check passed"})).await.unwrap();
    call(&tool, "ses_tool", act("complete")).await.unwrap();
    f.cleanup();
}

#[compio::test]
async fn the_goal_records_who_set_it_and_older_records_count_as_the_users() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    let root = id("ses_tool");
    blank(&f, &["ses_tool"]).await;
    let stored = || {
        let state = tool.autonomy.get(&root).unwrap().encode();
        let value: serde_json::Value =
            serde_json::from_str(&ycoding_schema::stringify_json(&state)).unwrap();
        value["goal"].clone()
    };
    let origin = || (stored()["setBy"].clone(), stored()["userText"].clone());
    let none = serde_json::Value::Null;

    call(&tool, "ses_tool", set("Own objective")).await.unwrap();
    assert_eq!(origin(), ("session".into(), none.clone()));
    tool.autonomy
        .change(
            &root,
            autonomy::GoalChange::Replace {
                text: "Own objective".into(),
                raw_text: None,
                max_no_progress: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(origin(), (none.clone(), none.clone()));

    for text in ["Rewritten once", "Rewritten twice"] {
        call(
            &tool,
            "ses_tool",
            serde_json::json!({"action":"update","text":text}),
        )
        .await
        .unwrap();
        assert_eq!(origin(), (none.clone(), "Own objective".into()));
    }
    call(&tool, "ses_tool", act("stop")).await.unwrap();
    call(
        &tool,
        "ses_tool",
        serde_json::json!({"action":"update","status":"active"}),
    )
    .await
    .unwrap();
    assert_eq!(origin().0, "session");

    let old = parse_json(r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"text":"Old","status":"active","iteration":2,"noProgress":0,"maxNoProgress":3}}"#).unwrap();
    let loaded = autonomy::State::read(Some(&old));
    assert_eq!(loaded.goal.as_ref().unwrap().iteration, 2);
    assert_eq!(loaded.encode(), old);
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
        serde_json::json!({"action":"set","text":"Other"}),
        serde_json::json!({"action":"update","text":"Other"}),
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

#[compio::test]
async fn completing_while_a_family_shell_runs_is_refused_without_a_charge() {
    let f = ToolFixture::new();
    let tool = tool(&f);
    tool.autonomy
        .set_goal(&id("ses_tool"), autonomy::Goal::new("Ship it", None, None))
        .await
        .unwrap();
    let (finish, finished) = futures_channel::oneshot::channel::<()>();
    tool.jobs
        .start(ycoding_core::job::StartInput {
            id: None,
            kind: "shell".into(),
            title: None,
            metadata: serde_json::json!({"sessionID": "ses_tool"})
                .as_object()
                .cloned(),
            run: Box::pin(async move {
                let _ = finished.await;
                Ok(String::new())
            }),
        })
        .unwrap();
    for _ in 0..2 {
        let message =
            error(call(&tool, "ses_tool", serde_json::json!({"action":"complete"})).await);
        assert!(message.contains("background shell in this Session family is still running"));
    }
    let goal = tool.autonomy.get(&id("ses_tool")).unwrap().goal.unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.no_progress, 0);
    drop(finish);
    f.cleanup();
}
