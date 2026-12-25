#[path = "session_support/deferred.rs"]
mod deferred;
#[allow(dead_code)]
#[path = "session_support/coordination_admission.rs"]
mod support;
#[path = "session_support"]
mod history {
    use super::support::record as support;
    pub mod checkpoint;
}

use async_lock::Barrier;
use maitake_sync::WaitQueue;
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use ycoding_core::{
    event_feed::Scope,
    tools::{builtin::project::Project, context::Context, registry::Tool},
};
use ycoding_schema::parse_json;
use ycoding_store::session::SessionTable;

fn isolated_work_test() -> bool {
    const CHILD: &str = "YCODING_TEST_PROJECT_WORK";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

async fn call(
    runtime: &ycoding_core::coordination::runtime::Runtime,
    caller: &str,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let project = Project {
        runtime: Arc::new(OnceLock::from(runtime.clone())),
    };
    let output = project
        .settle(
            parse_json(&request.to_string()).unwrap(),
            Context::new(caller, "test", "msg_master", "call_project").unwrap(),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(serde_json::from_str(&ycoding_schema::stringify_json(&output.structured)).unwrap())
}

async fn suspend_member(fixture: &support::Fixture, member: &str, reason: &str) {
    use serde_json::json;
    use ycoding_store::session::NewEvent;

    for (kind, data) in [
        ("started", json!({"sessionID":member})),
        ("interrupted", json!({"sessionID":member,"reason":reason})),
    ] {
        if kind == "interrupted" {
            fixture
                .sessions
                .suspend(&[support::id(member)], 2)
                .await
                .unwrap();
        }
        fixture
            .sessions
            .publish(NewEvent {
                id: format!("evt_{member}_{kind}").into(),
                aggregate_id: member.into(),
                created: 2,
                type_: format!("session.execution.{kind}.1").into(),
                data: parse_json(&data.to_string()).unwrap(),
            })
            .await
            .unwrap();
    }
}

#[compio::test]
async fn fresh_board_assignment_after_shutdown_is_admitted_once() {
    use serde_json::json;
    use ycoding_schema::coordination::TaskState;

    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let member = support::id("ses_alpha");
    suspend_member(&fixture, "ses_alpha", "shutdown").await;
    let runtime = fixture.runtime();
    runtime.recover().await.unwrap();
    runtime.resume_admitted().await.unwrap();
    support::quiesce(fixture.execution, &member).await;
    let trace = || support::trace(&fixture.sessions, &member);
    assert_eq!(trace(), ["started", "interrupted"]);
    assert_eq!(fixture.script.drains("ses_alpha"), 0);

    let task = json!({"action":"send","sessionID":"ses_alpha","text":"Check new work","taskTitle":"Check","messageID":"msg_fresh"});
    let sent = call(&runtime, "ses_master", task.clone()).await.unwrap();
    assert_eq!(sent["reconciled"], false);
    support::quiesce(fixture.execution, &member).await;
    let expected = [
        "started",
        "interrupted",
        "admitted:msg_fresh",
        "started",
        "succeeded",
    ];
    assert_eq!(trace(), expected);
    let id = support::message("msg_fresh");
    let receipt = fixture
        .sessions
        .admission(&member, &id, "user")
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.coordination_group_id.as_ref(),
        Some(fixture.group.id.as_lossless())
    );
    assert!(fixture.sessions.message(&id).unwrap().is_some());
    assert!(fixture.sessions.pending_list(&member).unwrap().is_empty());
    let retry = call(&runtime, "ses_master", task).await.unwrap();
    assert_eq!(retry["reconciled"], true);
    runtime.resume_admitted().await.unwrap();
    support::quiesce(fixture.execution, &member).await;
    assert_eq!(trace(), expected);
    assert_eq!(fixture.script.drains("ses_alpha"), 1);
    let board = runtime.board(&fixture.group.id).await.unwrap();
    assert_eq!(board.tasks.len(), 1);
    assert_eq!(board.tasks[0].task_id, id);
    assert_eq!(board.tasks[0].state, TaskState::Completed);
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn startup_and_reconciliation_do_not_dispatch_suspended_board_work() {
    use serde_json::json;
    use ycoding_schema::coordination::TaskState;

    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha", "ses_waiting", "ses_stopped", "ses_held"]).await;
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let runtime = fixture.runtime();
    let master = "ses_master";
    fixture
        .script
        .blocking
        .lock()
        .unwrap()
        .insert("ses_alpha".into());
    let predecessor = json!({"action":"send","sessionID":"ses_alpha","text":"Prepare","taskTitle":"Prepare","messageID":"msg_prepare"});
    call(&runtime, master, predecessor).await.unwrap();
    fixture.script.wait_for_member_start().await;
    let queued = json!({"action":"send","sessionID":"ses_waiting","text":"Check","taskTitle":"Check","messageID":"msg_waiting","dependsOnTaskIDs":["msg_prepare"]});
    call(&runtime, master, queued.clone()).await.unwrap();
    suspend_member(&fixture, "ses_waiting", "shutdown").await;
    suspend_member(&fixture, "ses_stopped", "user").await;
    let held = support::id("ses_held");
    hold_input(&fixture, &held).await;
    suspend_member(&fixture, "ses_held", "shutdown").await;
    fixture.script.release.add_permits(1);
    support::quiesce(fixture.execution, &support::id("ses_alpha")).await;

    let restarted = fixture.runtime();
    restarted.recover().await.unwrap();
    restarted.resume_admitted().await.unwrap();
    let board = restarted.board(&fixture.group.id).await.unwrap();
    assert_eq!(board.tasks[0].state, TaskState::Completed);
    assert_eq!(board.tasks[1].state, TaskState::Queued);
    assert_eq!(
        call(&restarted, master, queued).await.unwrap()["reconciled"],
        true
    );
    let stopped = json!({"action":"send","sessionID":"ses_stopped","text":"Stay stopped","taskTitle":"Stop","messageID":"msg_stopped"});
    call(&restarted, master, stopped).await.unwrap();
    let pending = json!({"action":"send","sessionID":"ses_held","text":"New work","taskTitle":"New","messageID":"msg_new"});
    call(&restarted, master, pending).await.unwrap();
    support::quiesce(fixture.execution, &held).await;
    assert_eq!(
        support::trace(&fixture.sessions, &held),
        ["admitted:msg_held", "started", "interrupted"]
    );
    assert!(
        fixture
            .sessions
            .pending(&support::message("msg_held"))
            .unwrap()
            .is_some()
    );
    assert_eq!(fixture.script.drains("ses_held"), 0);
    for name in ["ses_waiting", "ses_stopped"] {
        let id = support::id(name);
        support::quiesce(fixture.execution, &id).await;
        assert_eq!(
            support::trace(&fixture.sessions, &id),
            ["started", "interrupted"]
        );
        assert_eq!(fixture.script.drains(name), 0);
    }
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn synthetic_promotions_preserve_board_success() {
    if !isolated_work_test() {
        promotion_outcome("success").await;
    }
}

#[compio::test]
async fn synthetic_promotions_preserve_board_failure() {
    if !isolated_work_test() {
        promotion_outcome("failure").await;
    }
}

#[compio::test]
async fn replacement_prompt_does_not_credit_its_result_to_the_board() {
    if !isolated_work_test() {
        promotion_outcome("replacement").await;
    }
}

#[compio::test]
async fn interruption_after_synthetic_promotion_cancels_the_board_task() {
    if !isolated_work_test() {
        promotion_outcome("interruption").await;
    }
}

async fn promotion_outcome(outcome: &str) {
    use serde_json::json;
    use ycoding_core::session::pending::Request;
    use ycoding_schema::{DomainDecode, coordination::TaskState, event, session_pending};
    use ycoding_store::session::NewEvent;

    let fixture = support::fixture(["ses_alpha"]).await;
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let runtime = fixture.runtime();
    let member = support::id("ses_alpha");
    let sessions = &fixture.sessions;
    fixture
        .script
        .blocking
        .lock()
        .unwrap()
        .insert("ses_alpha".into());
    let task = json!({"action":"send","sessionID":"ses_alpha","text":"Check build","taskTitle":"Build","messageID":"msg_build"});
    call(&runtime, "ses_master", task.clone()).await.unwrap();
    fixture.script.wait_for_member_start().await;
    assert!(sessions.promote_next_queued(&member, 10).await.unwrap());
    let shell = json!({"text":"<shell id=\"sh_build\" state=\"completed\" command=\"build\">done</shell>","description":"build","metadata":{"source":"shell","shellID":"sh_build","invocationID":"call_build","state":"completed","exit":0}});
    let mut inputs = vec![
        ("msg_shell", "synthetic", shell),
        (
            "msg_notice",
            "synthetic",
            json!({"text":"Child finished","metadata":{"source":"subagent"}}),
        ),
    ];
    if outcome == "replacement" {
        inputs.push((
            "msg_replacement",
            "user",
            json!({"text":"Instead check docs","metadata":{"source":"shell"}}),
        ));
    }
    for (id, kind, data) in inputs {
        let input = json!({"type":kind,"data":data,"delivery":"steer"});
        sessions
            .admit(Request {
                id: support::message(id),
                session_id: member.clone(),
                event_id: event::Id::new(format!("evt_{id}")).unwrap(),
                created: 11,
                input: session_pending::Message::decode(&parse_json(&input.to_string()).unwrap())
                    .unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(sessions.promote_steers(&member, 12).await.unwrap(), 1);
        assert!(sessions.message(&support::message(id)).unwrap().is_some());
        if kind == "synthetic" {
            runtime.resume_admitted().await.unwrap();
            let board = runtime.board(&fixture.group.id).await.unwrap();
            assert_eq!(board.tasks[0].state, TaskState::Running);
        }
    }
    if outcome == "interruption" {
        fixture.execution.interrupt(&member).await.unwrap();
    } else {
        for (kind, mut data) in [
            (
                "step.started",
                json!({"agent":"build","model":{"providerID":"test","id":"test"}}),
            ),
            ("text.started", json!({"ordinal":0})),
            ("text.ended", json!({"ordinal":0,"text":"Check finished"})),
            (
                "step.ended",
                json!({"finish":"stop","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}}),
            ),
        ] {
            data["sessionID"] = json!("ses_alpha");
            data["assistantMessageID"] = json!("msg_answer");
            sessions
                .publish(NewEvent {
                    id: format!("evt_{}", kind.replace('.', "_")).into(),
                    aggregate_id: "ses_alpha".into(),
                    created: 13,
                    type_: format!("session.{kind}.1").into(),
                    data: parse_json(&data.to_string()).unwrap(),
                })
                .await
                .unwrap();
        }
        if outcome == "failure" {
            fixture
                .script
                .failing
                .lock()
                .unwrap()
                .insert("ses_alpha".into());
        }
        fixture.script.release.add_permits(1);
    }
    support::quiesce(fixture.execution, &member).await;
    let restarted = fixture.runtime();
    restarted.resume_admitted().await.unwrap();
    assert_eq!(
        call(&restarted, "ses_master", task).await.unwrap()["reconciled"],
        true
    );
    let board = restarted.board(&fixture.group.id).await.unwrap();
    assert_eq!(board.tasks.len(), 1);
    let settled = &board.tasks[0];
    assert_eq!(settled.task_id, support::message("msg_build"));
    match outcome {
        "replacement" | "interruption" => {
            assert_eq!(settled.state, TaskState::Cancelled);
            assert!(settled.result.is_none());
        }
        _ => {
            let (state, summary) = if outcome == "success" {
                (TaskState::Completed, "Check finished")
            } else {
                (TaskState::Failed, "Synthetic turn failure after start")
            };
            assert_eq!(settled.state, state);
            let result = settled.result.as_ref().unwrap();
            assert_eq!(result.message_id, Some(support::message("msg_answer")));
            assert_eq!(result.summary.as_ref().unwrap().as_str(), Some(summary));
        }
    }
    assert_eq!(fixture.script.drains("ses_alpha"), 1);
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn post_shutdown_assignment_waits_for_dependency() {
    if !isolated_work_test() {
        delayed_dispatch(false).await;
    }
}

#[compio::test]
async fn post_shutdown_assignment_waits_for_capacity() {
    if !isolated_work_test() {
        delayed_dispatch(true).await;
    }
}

async fn delayed_dispatch(capacity: bool) {
    use serde_json::json;
    use ycoding_schema::{DomainDecode, coordination as c};

    let fixture = support::fixture(["ses_alpha", "ses_waiting"]).await;
    let group = &fixture.group.id;
    if capacity {
        fixture
            .coordination
            .update(
                group,
                c::UpdateInput {
                    revision: fixture.group.revision,
                    name: None,
                    master_session_id: None,
                    member_session_ids: None,
                    settings: Some(
                        c::GroupSettings::decode(&parse_json(r#"{"concurrency":1}"#).unwrap())
                            .unwrap(),
                    ),
                },
            )
            .await
            .unwrap();
    }
    fixture.coordination.activate(group).unwrap();
    suspend_member(&fixture, "ses_waiting", "shutdown").await;
    let runtime = fixture.runtime();
    let member = support::id("ses_waiting");
    let master = "ses_master";
    let alpha = support::id("ses_alpha");
    let subscriber = fixture
        .feed
        .subscribe_types(
            Scope::Session(alpha.clone()),
            &["session.execution.succeeded.1"],
            || {},
        )
        .unwrap();
    fixture
        .script
        .blocking
        .lock()
        .unwrap()
        .insert("ses_alpha".into());
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Prepare","taskTitle":"Prepare","messageID":"msg_prepare"})).await.unwrap();
    fixture.script.wait_for_member_start().await;
    let mut task = json!({"action":"send","sessionID":"ses_waiting","text":"Check","taskTitle":"Check","messageID":"msg_waiting"});
    if !capacity {
        task["dependsOnTaskIDs"] = json!(["msg_prepare"]);
    }
    let id = support::message("msg_waiting");
    let admission = || fixture.sessions.admission(&member, &id, "user").unwrap();
    assert_eq!(
        call(&runtime, master, task.clone()).await.unwrap()["reconciled"],
        false
    );
    assert_eq!(
        call(&runtime, master, task.clone()).await.unwrap()["reconciled"],
        true
    );
    assert!(admission().is_none());
    assert_eq!(fixture.script.drains("ses_waiting"), 0);
    fixture.script.release.add_permits(1);
    support::quiesce(fixture.execution, &alpha).await;
    let completed = subscriber.next().unwrap().unwrap();
    let restarted = fixture.runtime();
    restarted.resume_admitted().await.unwrap();
    restarted.handle(&completed.payload).await.unwrap();
    assert!(
        admission().is_none(),
        "startup cannot restore dispatch authority"
    );
    assert_eq!(
        call(&runtime, master, task.clone()).await.unwrap()["reconciled"],
        true
    );
    assert!(
        admission().is_none(),
        "reconciliation cannot start suspended work"
    );
    fixture.coordination.pause(group).unwrap();
    runtime.handle(&completed.payload).await.unwrap();
    assert!(admission().is_none(), "a pause still blocks admission");
    fixture.coordination.activate(group).unwrap();
    runtime.handle(&completed.payload).await.unwrap();
    support::quiesce(fixture.execution, &member).await;
    assert!(
        admission().is_some(),
        "gate release must admit the fresh assignment"
    );
    assert!(fixture.sessions.message(&id).unwrap().is_some());
    runtime.handle(&completed.payload).await.unwrap();
    assert_eq!(
        call(&runtime, master, task).await.unwrap()["reconciled"],
        true
    );
    fixture.runtime().resume_admitted().await.unwrap();
    support::quiesce(fixture.execution, &member).await;
    assert_eq!(fixture.script.drains("ses_waiting"), 1);
    assert_eq!(
        support::trace(&fixture.sessions, &member),
        [
            "started",
            "interrupted",
            "admitted:msg_waiting",
            "started",
            "succeeded"
        ]
    );
    assert_eq!(
        runtime.board(group).await.unwrap().tasks[1].state,
        c::TaskState::Completed
    );
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn continuity_reports_stops_and_unknown_effects_without_retrying() {
    use serde_json::json;
    use ycoding_store::session::NewEvent;
    if isolated_work_test() {
        return;
    }
    let f = support::fixture(["ses_alpha", "ses_beta"]).await;
    f.coordination.activate(&f.group.id).unwrap();
    suspend_member(&f, "ses_alpha", "user").await;
    for (kind, data) in [
        ("started", json!({"sessionID":"ses_beta"})),
        (
            "failed",
            json!({"sessionID":"ses_beta","error":{"type":"interrupted","message":"Dispatch effect unknown"}}),
        ),
    ] {
        f.sessions
            .publish(NewEvent {
                id: format!("evt_beta_{kind}").into(),
                aggregate_id: "ses_beta".into(),
                created: 3,
                type_: format!("session.execution.{kind}.1").into(),
                data: parse_json(&data.to_string()).unwrap(),
            })
            .await
            .unwrap();
    }
    let group = &f.group.id;
    let view = f.runtime().continuity(group, None).await.unwrap();
    assert!(view.workers[0].stopped);
    assert!(view.workers[1].uncertain);
    assert!(
        f.coordination
            .continuity_for(&f.sessions, &support::id("ses_alpha"), None)
            .unwrap()
            .is_none()
    );
    let restart = ycoding_core::coordination::Service::new(f.store.client(), f.feed.clone());
    let after = restart
        .continuity_for(&f.sessions, &support::id("ses_master"), None)
        .unwrap()
        .unwrap();
    assert_eq!(view, after);
    f.coordination.pause(group).unwrap();
    assert!(
        restart
            .continuity_for(&f.sessions, &support::id("ses_master"), None)
            .unwrap()
            .is_none()
    );
    for id in ["ses_master", "ses_alpha", "ses_beta"] {
        assert_eq!(f.script.drains(id), 0);
    }
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn continuity_keeps_actionable_exclusions_and_checks_through_the_last_character() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let f = support::fixture(["ses_alpha"]).await;
    f.coordination.activate(&f.group.id).unwrap();
    let runtime = f.runtime();
    let master = "ses_master";
    let full = |sentinel: &str| format!("{}{sentinel}", "測".repeat(2000 - sentinel.len()));
    let objective = full("EXCLUDE_PRODUCTION");
    let acceptance = full("CHECK_ROLLBACK");
    call(&runtime, master, json!({"action":"track","workID":"safe","kind":"assignment","objective":objective,"acceptance":acceptance})).await.unwrap();
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Rehearse locally","taskTitle":"Dry run","messageID":"msg_safe"})).await.unwrap();
    support::quiesce(f.execution, &support::id("ses_alpha")).await;
    runtime.resume_admitted().await.unwrap();
    call(
        &runtime,
        master,
        json!({"action":"link","workID":"safe","revision":1,"taskID":"msg_safe"}),
    )
    .await
    .unwrap();
    let client = runtime.continuity(&f.group.id, None).await.unwrap();
    let tool = call(&runtime, master, json!({"action":"continuity"}))
        .await
        .unwrap();
    assert_eq!(tool["outcomes"][0]["objective"], objective);
    assert_eq!(tool["outcomes"][0]["acceptance"], acceptance);
    assert_eq!(tool["truncated"], false);
    let scoped = |id: &str| {
        f.coordination
            .continuity_for(&f.sessions, &support::id(id), None)
            .unwrap()
            .unwrap()
    };
    for view in [client, scoped(master), scoped("ses_alpha")] {
        let item = &view.outcomes[0];
        assert!(
            item.objective
                .as_str()
                .unwrap()
                .ends_with("EXCLUDE_PRODUCTION"),
            "the exclusion after character 500 is mandatory"
        );
        assert!(
            item.acceptance
                .as_str()
                .unwrap()
                .ends_with("CHECK_ROLLBACK"),
            "the final check is mandatory"
        );
        assert_eq!(item.objective.as_str(), Some(objective.as_str()));
        assert_eq!(item.acceptance.as_str(), Some(acceptance.as_str()));
        assert!(!view.truncated);
    }
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn continuity_recovers_compacted_master_without_replaying_assignment_or_review_notice() {
    use history::checkpoint;
    use serde_json::json;
    use ycoding_core::session::history_pruning;
    use ycoding_schema::{DomainEncode, coordination::TaskState, session_message::Info};
    if isolated_work_test() {
        return;
    }
    let mut f = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let owner = support::id(master);
    let member = support::id("ses_alpha");
    let client = f.store.client();
    ycoding_core::exec::spawn_blocking(move || checkpoint::session(&client, master))
        .await
        .unwrap();
    f.coordination.activate_async(&f.group.id).await.unwrap();
    let runtime = f.runtime();
    checkpoint::user(
        &f.sessions,
        master,
        "Private request for a local rehearsal",
        1,
    )
    .await;
    let objective = format!("{}Do not publish", "測".repeat(500));
    let acceptance = format!("{}Check rollback", "試".repeat(500));
    call(&runtime, master, json!({"action":"track","workID":"rehearsal","kind":"assignment","objective":objective,"acceptance":acceptance})).await.unwrap();
    call(
        &runtime,
        master,
        json!({"action":"decide","key":"destination","value":"Local only","revision":0}),
    )
    .await
    .unwrap();
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Private assignment details","taskTitle":"Rehearse","messageID":"msg_rehearsal"})).await.unwrap();
    support::quiesce(f.execution, &member).await;
    runtime.resume_admitted().await.unwrap();
    call(
        &runtime,
        master,
        json!({"action":"link","workID":"rehearsal","revision":1,"taskID":"msg_rehearsal"}),
    )
    .await
    .unwrap();
    runtime.review_work(100).await.unwrap();
    support::quiesce(f.execution, &owner).await;
    let history = f.sessions.context(&owner).unwrap();
    let [Info::User(_), Info::Synthetic(notice)] = history.as_slice() else {
        panic!("expected a single review notice after the original request")
    };
    assert_eq!(
        notice.description.as_ref().unwrap().as_str(),
        Some("Project work")
    );
    let receipt = f
        .sessions
        .admission(&owner, &notice.id, "synthetic")
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.notice_group_id.as_ref(),
        Some(f.group.id.as_lossless())
    );
    assert!(receipt.notice_member_session_id.is_none());
    let boundary = checkpoint::run(
        &f.sessions,
        master,
        "Private summary of the rehearsal",
        checkpoint::Outcome::Succeeded,
        101,
    )
    .await;
    let before = runtime.continuity(&f.group.id, None).await.unwrap();
    drop(runtime);
    let job = checkpoint::compaction(
        &f.store.client(),
        &f.sessions,
        master,
        &boundary,
        checkpoint::Compaction::Ended,
        102,
    )
    .await;
    let active = history_pruning::checkpoint(&f.store.snapshot().unwrap(), &owner)
        .unwrap()
        .unwrap();
    assert_eq!(active.text.as_str(), Some(checkpoint::SUMMARY));
    let context = f.sessions.context(&owner).unwrap();
    let [
        summary,
        Info::Compaction(ycoding_schema::session_message::Compaction::Completed(completed)),
    ] = context.as_slice()
    else {
        panic!("expected the checkpoint and its compaction completion only")
    };
    assert_eq!(
        *summary,
        history_pruning::checkpoint_message(&active)
            .unwrap()
            .message
    );
    assert_eq!(
        completed.job_id.encode(),
        ycoding_schema::JsonValue::String(job.as_str().into())
    );
    let logs = || [&owner, &member].map(|id| f.sessions.log(id, None, 100).unwrap());
    let compacted = logs();
    f.coordination = ycoding_core::coordination::Service::new(f.store.client(), f.feed.clone());
    let restarted = f.runtime();
    restarted.recover().await.unwrap();
    restarted.resume_admitted().await.unwrap();
    let read = json!({"action":"continuity"});
    let recovered = call(&restarted, master, read.clone()).await.unwrap();
    assert_eq!(recovered["masterSessionID"], master);
    assert_eq!(recovered["revision"], before.revision.as_str().unwrap());
    assert_eq!(recovered["decisions"][0]["value"], "Local only");
    let item = &recovered["outcomes"][0];
    assert_eq!(item["workID"], "rehearsal");
    assert_eq!(item["taskID"], "msg_rehearsal");
    assert_eq!(item["state"], "review");
    assert_eq!(item["objective"], objective);
    assert_eq!(item["acceptance"], acceptance);
    assert_eq!(recovered["workers"][0]["state"], "completed");
    assert!(!recovered.to_string().contains("Private"));
    restarted.review_work(200).await.unwrap();
    assert_eq!(call(&restarted, master, read).await.unwrap(), recovered);
    for id in [&owner, &member] {
        support::quiesce(f.execution, id).await;
        assert!(f.sessions.pending_list(id).unwrap().is_empty());
    }
    assert_eq!(logs(), compacted);
    assert_eq!(f.script.drains(master), 1);
    assert_eq!(f.script.drains("ses_alpha"), 1);
    let board = restarted.board(&f.group.id).await.unwrap();
    assert_eq!(board.tasks.len(), 1);
    assert_eq!(board.tasks[0].task_id, support::message("msg_rehearsal"));
    assert_eq!(board.tasks[0].state, TaskState::Completed);
    f.execution.shutdown().await.unwrap();
}

async fn replace_master_and_restart(
    f: &mut support::Fixture,
) -> ycoding_core::coordination::runtime::Runtime {
    f.store
        .submit(|tx| SessionTable::insert(tx, &support::record::record("ses_next")))
        .unwrap()
        .await
        .unwrap();
    f.coordination
        .update(
            &f.group.id,
            ycoding_schema::coordination::UpdateInput {
                revision: f.group.revision,
                name: None,
                master_session_id: Some(support::id("ses_next")),
                member_session_ids: None,
                settings: None,
            },
        )
        .await
        .unwrap();
    f.coordination = ycoding_core::coordination::Service::new(f.store.client(), f.feed.clone());
    let restarted = f.runtime();
    restarted.recover().await.unwrap();
    restarted.resume_admitted().await.unwrap();
    restarted
}

#[compio::test]
async fn continuity_supersedes_only_the_current_scoped_decision() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let mut f = support::fixture(["ses_alpha"]).await;
    let runtime = f.runtime();
    let master = "ses_master";
    f.coordination.activate(&f.group.id).unwrap();
    let read = json!({"action":"continuity"});
    let decide = |revision, value: &str| json!({"action":"decide","key":"target","value":value,"revision":revision});
    let first = call(&runtime, master, decide(0, "preview")).await;
    assert!(
        first.is_ok(),
        "Master records a Project decision: {first:?}"
    );
    assert!(call(&runtime, master, decide(0, "stale")).await.is_err());
    assert!(
        call(&runtime, "ses_alpha", decide(1, "changed"))
            .await
            .is_err()
    );
    call(&runtime, master, decide(1, "release")).await.unwrap();
    call(&runtime, master, json!({"action":"track","kind":"assignment","workID":"check","objective":"Check build","acceptance":"Build passes"})).await.unwrap();
    call(
        &runtime,
        master,
        json!({"action":"decide","workID":"check","key":"target","value":"test","revision":0}),
    )
    .await
    .unwrap();
    let view = call(&f.runtime(), master, read.clone()).await.unwrap();
    let decisions = view["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .any(|d| d["value"] == "release" && d["supersedes"] == 1 && d["revision"] == 2)
    );
    assert!(
        decisions
            .iter()
            .any(|d| d["workID"] == "check" && d["value"] == "test")
    );
    let quiet = call(
        &runtime,
        master,
        json!({"action":"continuity","sinceRevision":view["revision"]}),
    )
    .await
    .unwrap();
    assert_eq!(quiet["changed"], false);
    for key in ["outcomes", "workers", "decisions"] {
        assert_eq!(quiet[key], json!([]));
    }
    assert!(
        call(&runtime, master, decide(2, &"x".repeat(501)))
            .await
            .is_err()
    );
    assert_eq!(call(&runtime, master, read.clone()).await.unwrap(), view);
    let restarted = replace_master_and_restart(&mut f).await;
    assert!(call(&runtime, master, read.clone()).await.is_err());
    let replacement = call(&restarted, "ses_next", read).await.unwrap();
    assert_eq!(replacement["decisions"], view["decisions"]);
    assert_eq!(replacement["outcomes"], view["outcomes"]);
    assert!(support::trace(&f.sessions, &support::id("ses_next")).is_empty());
    assert_eq!(f.script.drains("ses_next"), 0);
    assert_eq!(f.script.drains(master), 0);
    assert_eq!(f.script.drains("ses_alpha"), 0);
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn decision_capacity_counts_current_scopes_and_closure_releases_only_its_slot() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let f = support::fixture(["ses_alpha"]).await;
    f.coordination.activate(&f.group.id).unwrap();
    let runtime = f.runtime();
    let master = "ses_master";
    let decide = |key: &str, value: &str, revision: i64| json!({"action":"decide","key":key,"value":value,"revision":revision});
    call(&runtime, master, json!({"action":"track","workID":"check","kind":"assignment","objective":"Compare products","acceptance":"Quantities match"})).await.unwrap();
    let mut scoped = decide("target", "preview", 0);
    scoped["workID"] = json!("check");
    call(&runtime, master, scoped).await.unwrap();
    call(&runtime, master, decide("target", "local", 0))
        .await
        .unwrap();
    for n in 0..30 {
        call(&runtime, master, decide(&format!("rule_{n}"), "keep", 0))
            .await
            .unwrap();
    }
    let read = json!({"action":"continuity"});
    let full = call(&runtime, master, read.clone()).await.unwrap();
    assert_eq!(full["decisions"].as_array().unwrap().len(), 32);
    let extra = decide("extra", "no publication", 0);
    assert!(call(&runtime, master, extra.clone()).await.is_err());
    call(&runtime, master, decide("target", "local", 1))
        .await
        .unwrap();
    assert_eq!(call(&runtime, master, read.clone()).await.unwrap(), full);
    let replacement = "例".repeat(500);
    call(&runtime, master, decide("target", &replacement, 1))
        .await
        .unwrap();
    call(&runtime, master, json!({"action":"resolve","workID":"check","revision":1,"outcome":"cancelled","evidence":"Withdrawn"})).await.unwrap();
    call(&f.runtime(), master, extra).await.unwrap();
    let current = call(&f.runtime(), master, read).await.unwrap();
    let decisions = current["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 32);
    assert!(
        decisions
            .iter()
            .all(|record| record.get("workID").is_none())
    );
    let target = decisions
        .iter()
        .find(|record| record["key"] == "target")
        .unwrap();
    assert_eq!(target["value"], replacement);
    assert_eq!(target["supersedes"], 1);
    assert_eq!(f.script.drains(master), 0);
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn continuity_survives_legacy_records_and_master_replacement_without_replay() {
    use serde_json::json;
    use ycoding_store::{
        coordination::{WorkArchive, WorkArchiveTable},
        resources::{Kv, KvTable},
        session::Document,
    };
    if isolated_work_test() {
        return;
    }
    let mut f = support::fixture(["ses_alpha"]).await;
    let group = f.group.id.clone();
    f.coordination.activate(&group).unwrap();
    let key = ycoding_store::coordination::work_name(group.as_lossless());
    let objective = format!("{}Keep offline", "測".repeat(500));
    let acceptance = format!("{}Compare counts", "試".repeat(500));
    let evidence = format!("{}!", "済".repeat(500));
    let archived = json!({
        "definition":{"workID":"withdrawn","objective":objective,"acceptance":acceptance,"kind":"assignment"},
        "priority":3,"revision":2,"stage":"cancelled","after":0,"occurrence":1,"notified":false,"evidence":evidence
    });
    let group_id = group.as_lossless().clone();
    f.store.submit(move |tx| {
        WorkArchiveTable::insert(tx, &WorkArchive {
            group_id, work_id: "withdrawn".into(), task_id: None,
            value: Document::new(parse_json(&archived.to_string()).unwrap())?,
        })?;
        let document = json!({"open":true,"batch":[],"items":[{
            "definition":{"workID":"daily","objective":"Review inventory","acceptance":"Inventory agrees","kind":"routine","intervalMinutes":10},
            "priority":4,"revision":7,"stage":"scheduled","after":0,"next_due":100,"occurrence":2,"notified":false
        }]});
        KvTable::insert(tx, &Kv { key, value: Document::new(parse_json(&document.to_string()).unwrap())?, time_created:1, time_updated:1 })
    }).unwrap().await.unwrap();
    let read = json!({"action":"continuity"});
    let before = call(&f.runtime(), "ses_master", read.clone()).await;
    assert!(
        before.is_ok(),
        "Read old work without transcripts or backfill: {before:?}"
    );
    let before = before.unwrap();
    assert_eq!(before["outcomes"][0]["nextDueAt"], 100);
    assert_eq!(before["outcomes"].as_array().unwrap().len(), 2);
    let closed = &before["outcomes"][1];
    assert_eq!(closed["workID"], "withdrawn");
    assert_eq!(closed["state"], "cancelled");
    assert_eq!(closed["objective"], objective);
    assert_eq!(closed["acceptance"], acceptance);
    assert_eq!(closed["evidence"], "済".repeat(500));
    assert_eq!(before["truncated"], true);
    assert_eq!(before["decisions"], json!([]));
    let restarted = replace_master_and_restart(&mut f).await;
    assert!(call(&restarted, "ses_master", read.clone()).await.is_err());
    let after = call(
        &restarted,
        "ses_next",
        json!({"action":"continuity","sinceRevision":before["revision"]}),
    )
    .await
    .unwrap();
    assert_eq!(after["masterSessionID"], "ses_next");
    assert_eq!(after["changed"], true);
    assert_eq!(after["outcomes"], before["outcomes"]);
    assert_eq!(after["decisions"], json!([]));
    let full = call(
        &restarted,
        "ses_next",
        json!({"action":"work","workID":"withdrawn"}),
    )
    .await
    .unwrap();
    assert_eq!(full["items"][0]["evidence"], evidence);
    let next = support::id("ses_next");
    assert!(f.sessions.context(&next).unwrap().is_empty());
    assert!(f.sessions.pending_list(&next).unwrap().is_empty());
    assert_eq!(f.script.drains("ses_next"), 0);
    for now in [100, 200, 300] {
        f.coordination = ycoding_core::coordination::Service::new(f.store.client(), f.feed.clone());
        f.runtime().review_work(now).await.unwrap();
        support::quiesce(f.execution, &next).await;
    }
    let messages = f.sessions.context(&next).unwrap();
    let [ycoding_schema::session_message::Info::Synthetic(notice)] = messages.as_slice() else {
        panic!("expected one promoted review notice and no other prompts")
    };
    assert_eq!(
        notice.description.as_ref().unwrap().as_str(),
        Some("Project work")
    );
    assert_eq!(
        support::trace(&f.sessions, &next),
        [
            format!("admitted:{}", notice.id.as_lossless().as_str().unwrap()),
            "started".into(),
            "succeeded".into()
        ]
    );
    for id in ["ses_master", "ses_alpha", "ses_next"] {
        assert!(
            f.sessions
                .pending_list(&support::id(id))
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(f.script.drains("ses_next"), 1);
    assert_eq!(f.script.drains("ses_master"), 0);
    assert_eq!(f.script.drains("ses_alpha"), 0);
    let current = call(&f.runtime(), "ses_next", read.clone()).await.unwrap();
    assert_eq!(current["outcomes"][0]["occurrence"], 3);
    assert_eq!(&current["outcomes"][1], closed);
    call(&restarted, "ses_next", json!({"action":"resolve","workID":"daily","revision":8,"outcome":"cancelled","evidence":"No longer due"})).await.unwrap();
    let archived = call(&f.runtime(), "ses_next", read.clone()).await.unwrap();
    assert_eq!(archived["outcomes"][0]["workID"], "daily");
    assert_eq!(
        &archived["outcomes"][1], closed,
        "first new closure preserves the legacy archive window"
    );
    assert_eq!(archived["truncated"], true);
    f.coordination.pause(&group).unwrap();
    assert!(call(&f.runtime(), "ses_next", read).await.is_err());
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn continuity_note_is_bound_to_one_unresolved_attempt_and_yields_to_settlement() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let f = support::fixture(["ses_alpha", "ses_beta"]).await;
    let master = "ses_master";
    let runtime = f.runtime();
    f.coordination.activate(&f.group.id).unwrap();
    f.script.blocking.lock().unwrap().insert("ses_alpha".into());
    call(&runtime, master, json!({"action":"track","workID":"check","kind":"assignment","objective":"Check result","acceptance":"Open the result"})).await.unwrap();
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Private assignment body","taskTitle":"Check","messageID":"msg_check"})).await.unwrap();
    f.script.wait_for_member_start().await;
    call(
        &runtime,
        master,
        json!({"action":"link","workID":"check","revision":1,"taskID":"msg_check"}),
    )
    .await
    .unwrap();
    let note = |task: &str| json!({"action":"checkpoint","workID":"check","revision":2,"taskID":task,"note":"Waiting for artifact"});
    assert!(call(&runtime, master, note("msg_old")).await.is_err());
    let saved = call(&runtime, master, note("msg_check")).await;
    assert!(
        saved.is_ok(),
        "Explicit unresolved fact accepted: {saved:?}"
    );
    assert!(call(&runtime, master, note("msg_check")).await.is_err());
    let read = json!({"action":"continuity"});
    let pending = call(&runtime, master, read.clone()).await.unwrap();
    assert_eq!(pending["workers"][0]["sessionID"], "ses_alpha");
    assert_eq!(pending["workers"][0]["taskID"], "msg_check");
    assert_eq!(pending["workers"][0]["pending"], true);
    assert!(pending["workers"][0]["note"].is_null());
    assert!(!pending.to_string().contains("Private assignment body"));
    assert!(
        f.sessions
            .promote_next_queued(&support::id("ses_alpha"), 10)
            .await
            .unwrap()
    );
    call(
        &runtime,
        master,
        json!({"action":"decide","key":"region","value":"Project only","revision":0}),
    )
    .await
    .unwrap();
    call(
        &runtime,
        master,
        json!({"action":"decide","workID":"check","key":"region","value":"Fixture","revision":0}),
    )
    .await
    .unwrap();
    let view = |id: &str| {
        f.coordination
            .continuity_for(&f.sessions, &support::id(id), None)
            .unwrap()
            .unwrap()
    };
    let alpha = view("ses_alpha");
    assert_eq!(alpha.workers.len(), 1);
    assert_eq!(
        alpha.workers[0].note.as_ref().unwrap().as_str(),
        Some("Waiting for artifact")
    );
    assert_eq!(alpha.decisions.len(), 1);
    assert_eq!(alpha.decisions[0].value.as_str(), Some("Fixture"));
    assert_eq!(alpha.outcomes.len(), 1);
    let beta = view("ses_beta");
    assert!(beta.decisions.is_empty());
    assert!(beta.outcomes.is_empty());
    assert_eq!(beta.workers.len(), 1);
    assert_eq!(beta.workers[0].session_id, support::id("ses_beta"));
    assert!(call(&runtime, "ses_alpha", read.clone()).await.is_err());
    f.script.release.add_permits(1);
    support::quiesce(f.execution, &support::id("ses_alpha")).await;
    runtime.resume_admitted().await.unwrap();
    let settled = call(&f.runtime(), master, read).await.unwrap();
    assert_eq!(settled["outcomes"][0]["state"], "review");
    assert_eq!(settled["workers"][0]["state"], "completed");
    assert!(settled["workers"][0]["note"].is_null());
    assert_eq!(f.script.drains("ses_alpha"), 1);
    call(
        &runtime,
        master,
        json!({"action":"remove","sessionID":"ses_alpha"}),
    )
    .await
    .unwrap();
    assert!(
        f.coordination
            .continuity_for(&f.sessions, &support::id("ses_alpha"), None)
            .unwrap()
            .is_none()
    );
    f.coordination
        .add_member(&f.group.id, support::id("ses_alpha"), None, true)
        .await
        .unwrap();
    let rejoined = view("ses_alpha");
    assert!(rejoined.workers[0].task_id.is_none());
    assert!(rejoined.decisions.is_empty());
    assert!(rejoined.outcomes.is_empty());
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn project_work_requires_fresh_evidence_after_board_success() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let runtime = fixture.runtime();
    let request = json!({"action":"track","workID":"startup","kind":"assignment","objective":"Improve startup","acceptance":"Measure application startup"});
    assert!(call(&runtime, master, request.clone()).await.is_err());
    fixture.coordination.activate(&fixture.group.id).unwrap();
    assert!(call(&runtime, "ses_alpha", request.clone()).await.is_err());
    let tracked = call(&runtime, master, request.clone())
        .await
        .expect("Master can track an objective independently of Board execution");
    assert_eq!(tracked["item"]["revision"], 1);
    assert_eq!(tracked, call(&runtime, master, request).await.unwrap());
    let verify = |revision, task: &str| json!({"action":"resolve","workID":"startup","taskID":task,"revision":revision,"outcome":"verified","evidence":"Startup measured in the target build"});
    assert!(
        call(&runtime, master, verify(1, "msg_startup"))
            .await
            .is_err()
    );
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Measure startup","taskTitle":"Startup","messageID":"msg_startup"})).await.unwrap();
    support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
    runtime.resume_admitted().await.unwrap();
    let link = |revision| json!({"action":"link","workID":"startup","revision":revision,"taskID":"msg_startup"});
    call(&runtime, master, link(1)).await.unwrap();
    let restarted = fixture.runtime();
    let read = call(&restarted, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(read["items"][0]["state"], "review");
    assert_eq!(read["items"][0]["taskID"], "msg_startup");
    assert!(call(&restarted,master,json!({"action":"resolve","workID":"startup","revision":2,"outcome":"verified","evidence":"No task"})).await.is_err(), "verification must identify the inspected task");
    assert!(
        call(&restarted, master, verify(1, "msg_startup"))
            .await
            .is_err()
    );
    call(&restarted, master, json!({"action":"resolve","workID":"startup","revision":2,"outcome":"rework","evidence":"Wrong build"})).await.unwrap();
    assert!(call(&restarted, master, link(3)).await.is_err());
    assert!(
        call(&restarted, master, verify(3, "msg_startup"))
            .await
            .is_err()
    );
    call(&restarted, master, json!({"action":"send","sessionID":"ses_alpha","text":"Measure new build","taskTitle":"Recheck","messageID":"msg_new_build"})).await.unwrap();
    support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
    restarted.resume_admitted().await.unwrap();
    call(
        &restarted,
        master,
        json!({"action":"link","workID":"startup","revision":3,"taskID":"msg_new_build"}),
    )
    .await
    .unwrap();
    assert!(
        call(&restarted, master, verify(4, "msg_startup"))
            .await
            .is_err()
    );
    let accepted = call(&restarted, master, verify(4, "msg_new_build"))
        .await
        .unwrap();
    assert_eq!(accepted["item"]["state"], "verified");
    let archived = call(
        &fixture.runtime(),
        master,
        json!({"action":"work","workID":"startup"}),
    )
    .await
    .unwrap();
    assert_eq!(archived["items"][0], accepted["item"]);
    let current = call(&fixture.runtime(), master, json!({"action":"continuity"})).await;
    assert!(
        current.is_ok(),
        "Fresh Master recovers the verified result: {current:?}"
    );
    let current = current.unwrap();
    assert_eq!(current["outcomes"].as_array().unwrap().len(), 1);
    assert_eq!(current["outcomes"][0]["state"], "verified");
    assert_eq!(current["outcomes"][0]["taskID"], "msg_new_build");
    assert_eq!(
        current["outcomes"][0]["evidence"],
        "Startup measured in the target build"
    );
    assert_eq!(fixture.script.drains("ses_alpha"), 2);
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn closed_work_stays_lookupable_without_growing_the_active_book() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let runtime = fixture.runtime();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let track = |n| json!({"action":"track","workID":format!("release_{n}"),"kind":"assignment","objective":"Review build","acceptance":"Version matches"});
    for n in 0..65 {
        call(&runtime, master, track(n)).await.unwrap();
        call(&runtime,master,json!({"action":"resolve","workID":format!("release_{n}"),"revision":1,"outcome":"cancelled","evidence":"Superseded"})).await.unwrap();
    }
    let restart = fixture.runtime();
    let active = call(&restart, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(active["items"].as_array().unwrap().len(), 0);
    let recent = restart.continuity(&fixture.group.id, None).await.unwrap();
    assert!(recent.truncated);
    assert_eq!(recent.outcomes.len(), 8);
    assert_eq!(recent.outcomes[0].work_id.as_str(), Some("release_64"));
    let client = fixture.store.client();
    let key = ycoding_store::coordination::work_name(fixture.group.id.as_lossless());
    ycoding_core::exec::spawn_blocking(move || {
        let snapshot = client.snapshot().unwrap();
        assert!(
            ycoding_store::resources::get_kv(&snapshot, &key)
                .unwrap()
                .is_none(),
            "closed projects must leave the periodic review scan"
        );
    })
    .await
    .unwrap();
    let closed = call(
        &restart,
        master,
        json!({"action":"work","workID":"release_0"}),
    )
    .await
    .unwrap();
    assert_eq!(closed["items"][0]["evidence"], "Superseded");
    assert_eq!(
        call(&restart, master, track(0)).await.unwrap()["item"],
        closed["items"][0]
    );
    let mut conflict = track(0);
    conflict["objective"] = json!("Different objective");
    assert!(call(&restart, master, conflict).await.is_err());
    assert_eq!(
        call(
            &restart,
            master,
            json!({"action":"work","workID":"unknown"})
        )
        .await
        .unwrap()["items"],
        json!([])
    );
    for n in 65..129 {
        call(&restart, master, track(n)).await.unwrap();
    }
    assert!(call(&restart, master, track(129)).await.is_err());
    assert_eq!(
        call(&restart, master, json!({"action":"work"}))
            .await
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        64
    );
    fixture.execution.shutdown().await.unwrap();
}

async fn hold_input(fixture: &support::Fixture, id: &ycoding_schema::session::Id) {
    use ycoding_schema::{event, session_delivery::Delivery, session_pending};
    fixture
        .execution
        .prompt(
            ycoding_core::session::pending::Request {
                id: support::message("msg_held"),
                session_id: id.clone(),
                input: session_pending::Message::User(session_pending::UserMessage {
                    delivery: Delivery::Queue,
                    data: session_pending::UserData {
                        text: "Do not start yet".into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                }),
                event_id: event::Id::new("evt_held").unwrap(),
                created: 1,
            },
            Some(false),
        )
        .await
        .unwrap();
}

#[compio::test]
async fn due_work_does_not_wake_a_master_with_held_input_or_revive_cancelled_work() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let runtime = fixture.runtime();
    let master = "ses_master";
    let id = support::id(master);
    fixture.coordination.activate(&fixture.group.id).unwrap();
    call(&runtime, master, json!({"action":"track","workID":"reports","kind":"assignment","objective":"Prepare reports","acceptance":"Open the reports"})).await.unwrap();
    hold_input(&fixture, &id).await;
    fixture.runtime().review_work(100).await.unwrap();
    support::quiesce(fixture.execution, &id).await;
    assert_eq!(fixture.script.drains(master), 0);
    assert_eq!(fixture.sessions.pending_list(&id).unwrap().len(), 1);
    assert!(
        fixture
            .sessions
            .pending(&support::message("msg_held"))
            .unwrap()
            .is_some()
    );
    fixture.coordination.pause(&fixture.group.id).unwrap();
    call(&runtime, master, json!({"action":"resolve","workID":"reports","revision":1,"outcome":"cancelled","evidence":"User withdrew assignment"})).await.unwrap();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    fixture.execution.wake(&id).unwrap();
    support::quiesce(fixture.execution, &id).await;
    fixture.runtime().review_work(200).await.unwrap();
    support::quiesce(fixture.execution, &id).await;
    assert_eq!(fixture.script.drains(master), 1);
    assert!(fixture.sessions.pending_list(&id).unwrap().is_empty());
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn deferred_attention_allows_due_work_but_live_waits_still_block() {
    if isolated_work_test() {
        return;
    }
    let f = support::fixture(["ses_alpha"]).await;
    let master = support::id("ses_master");
    f.coordination.activate(&f.group.id).unwrap();
    let runtime = f.runtime();
    call(&runtime,"ses_master",serde_json::json!({"action":"track","workID":"docs","kind":"assignment","objective":"Check docs","acceptance":"Links resolve"})).await.unwrap();
    deferred::open(&f.store, &master).await;
    assert!(
        f.sessions
            .index_snapshot()
            .unwrap()
            .activity
            .waiting_roots
            .contains(master.as_lossless())
    );
    let waiting = f
        .sessions
        .live_source(ycoding_core::session::index::Live::Waiting);
    waiting.publish([master.as_lossless().clone()].into());
    runtime.review_work(100).await.unwrap();
    support::quiesce(f.execution, &master).await;
    assert_eq!(f.script.drains("ses_master"), 0);
    drop(waiting);
    for now in [200, 300] {
        f.runtime().review_work(now).await.unwrap();
        support::quiesce(f.execution, &master).await;
        assert_eq!(f.script.drains("ses_master"), 1);
    }
    deferred::assert_pending(&f.store, &master);
    f.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn changing_one_item_after_promotion_does_not_redeliver_its_siblings() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let id = support::id(master);
    let runtime = fixture.runtime();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    for work in ["docs", "tests"] {
        call(&runtime, master, json!({"action":"track","workID":work,"kind":"assignment","objective":work,"acceptance":"Review results"})).await.unwrap();
    }
    runtime.review_work(100).await.unwrap();
    support::quiesce(fixture.execution, &id).await;
    assert_eq!(fixture.script.drains(master), 1);
    call(&runtime, master, json!({"action":"resolve","workID":"docs","revision":1,"outcome":"cancelled","evidence":"Withdrawn"})).await.unwrap();
    let restarted = fixture.runtime();
    restarted.review_work(200).await.unwrap();
    support::quiesce(fixture.execution, &id).await;
    assert_eq!(
        fixture.script.drains(master),
        1,
        "tests was already delivered"
    );
    call(
        &restarted,
        master,
        json!({"action":"prioritize","workID":"tests","revision":1,"priority":5}),
    )
    .await
    .unwrap();
    restarted.review_work(300).await.unwrap();
    support::quiesce(fixture.execution, &id).await;
    assert_eq!(
        fixture.script.drains(master),
        2,
        "a new revision needs review"
    );
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn routine_catches_up_once_after_pause_without_replaying_a_promoted_notice() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let runtime = fixture.runtime();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let routine = |interval| json!({"action":"track", "workID":"daily", "objective":"Report startup", "acceptance":"Show measured duration", "kind":"routine", "intervalMinutes":interval, "firstDueAt":now-900_000});
    assert!(call(&runtime, master, routine(4)).await.is_err());
    call(&runtime, master, routine(5)).await.unwrap();
    assert!(call(&runtime, master, routine(10)).await.is_err());
    call(&runtime, master, json!({"action":"track","workID":"weekly","kind":"routine","objective":"Check CI","acceptance":"Show result","priority":5,"intervalMinutes":10080,"firstDueAt":now})).await.unwrap();
    fixture.coordination.pause(&fixture.group.id).unwrap();
    runtime.review_work(now).await.unwrap();
    assert_eq!(fixture.script.drains(master), 0);
    fixture.coordination.activate(&fixture.group.id).unwrap();
    runtime.review_work(now).await.unwrap();
    support::quiesce(fixture.execution, &support::id(master)).await;
    assert_eq!(fixture.script.drains(master), 1);
    let restart = fixture.runtime();
    restart.review_work(now + 900_000).await.unwrap();
    restart.review_work(now + 900_000).await.unwrap();
    support::quiesce(fixture.execution, &support::id(master)).await;
    assert_eq!(fixture.script.drains(master), 1);
    let list = call(&restart, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(list["items"][0]["workID"], "weekly");
    assert_eq!(list["items"][1]["occurrence"], 1);
    assert_eq!(list["items"][1]["state"], "ready");
    assert_eq!(list["items"][1]["revision"], 2);
    call(&restart, master, json!({"action":"resolve","workID":"weekly","revision":2,"outcome":"cancelled","evidence":"Withdrawn"})).await.unwrap();
    call(&restart, master, json!({"action":"send","sessionID":"ses_alpha","text":"Time startup","taskTitle":"Measure","messageID":"msg_daily"})).await.unwrap();
    support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
    restart.resume_admitted().await.unwrap();
    call(
        &restart,
        master,
        json!({"action":"link","workID":"daily","revision":2,"taskID":"msg_daily"}),
    )
    .await
    .unwrap();
    let next = call(&restart, master, json!({"action":"resolve","workID":"daily","revision":3,"outcome":"verified","taskID":"msg_daily","evidence":"Duration in the run output"})).await.unwrap();
    assert_eq!(next["item"]["state"], "scheduled");
    let deadline = next["item"]["nextDueAt"].as_i64().unwrap();
    assert!(deadline > now);
    assert_eq!((deadline - now) % 300_000, 0);
    restart.review_work(deadline - 1).await.unwrap();
    assert_eq!(fixture.script.drains(master), 1);
    restart.review_work(deadline).await.unwrap();
    support::quiesce(fixture.execution, &support::id(master)).await;
    assert_eq!(fixture.script.drains(master), 2);
    let list = call(&restart, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(list["items"][0]["occurrence"], 2);
    assert!(list["items"][0]["taskID"].is_null());
    assert!(
        call(
            &restart,
            master,
            json!({"action":"link","workID":"daily","revision":5,"taskID":"msg_daily"})
        )
        .await
        .is_err()
    );
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn fast_responsibility_completion_before_link_does_not_trigger_other_checks() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let runtime = fixture.runtime();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    for id in ["docs", "tests"] {
        let tracked = call(&runtime,master,json!({"action":"track","workID":id,"kind":"responsibility","objective":id,"acceptance":"Check release"})).await.unwrap();
        let task = tracked["item"]["checkTaskID"].as_str().unwrap();
        call(&runtime,master,json!({"action":"send","sessionID":"ses_alpha","messageID":task,"text":"Check release","taskTitle":"Check"})).await.unwrap();
        support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
        runtime.resume_admitted().await.unwrap();
        if id == "tests" {
            fixture.runtime().review_work(90).await.unwrap();
            support::quiesce(fixture.execution, &support::id(master)).await;
            let list = call(&runtime, master, json!({"action":"work"}))
                .await
                .unwrap();
            assert_eq!(
                list["items"][0]["state"], "watching",
                "a fast responsibility check is not independent work"
            );
            assert_eq!(list["items"][1]["checkTaskID"], task);
        }
        let linked = call(
            &runtime,
            master,
            json!({"action":"link","workID":id,"revision":1,"taskID":task}),
        )
        .await
        .unwrap();
        assert_eq!(linked["item"]["state"], "review");
        call(&runtime,master,json!({"action":"resolve","workID":id,"revision":2,"outcome":"verified","taskID":task,"evidence":"Read release report"})).await.unwrap();
    }
    assert_eq!(fixture.script.drains("ses_alpha"), 2);
    let check = call(&runtime, master, json!({"action":"track","workID":"examples","kind":"responsibility","objective":"Examples","acceptance":"Pass"})).await.unwrap();
    let reserved = &check["item"]["checkTaskID"];
    call(&runtime, master, json!({"action":"track","workID":"release","kind":"assignment","objective":"Ship","acceptance":"Release exists"})).await.unwrap();
    call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","messageID":reserved,"text":"Check examples","taskTitle":"Examples"})).await.unwrap();
    support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
    runtime.resume_admitted().await.unwrap();
    call(&runtime, master, json!({"action":"resolve","workID":"examples","revision":1,"outcome":"cancelled","evidence":"Withdrawn before linking"})).await.unwrap();
    let restarted = fixture.runtime();
    assert!(
        call(
            &restarted,
            master,
            json!({"action":"link","workID":"release","revision":1,"taskID":reserved})
        )
        .await
        .is_err()
    );
    restarted.review_work(200).await.unwrap();
    support::quiesce(fixture.execution, &support::id(master)).await;
    for id in ["docs", "tests"] {
        let result = call(&restarted, master, json!({"action":"work","workID":id}))
            .await
            .unwrap();
        assert_eq!(result["items"][0]["state"], "watching");
    }
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn responsibilities_ignore_each_others_checks_without_losing_real_completions() {
    use serde_json::json;
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let master = "ses_master";
    let runtime = fixture.runtime();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let run = async |task: &str| {
        call(&runtime, master, json!({"action":"send","sessionID":"ses_alpha","text":"Check release","taskTitle":"Check","messageID":task})).await.unwrap();
        support::quiesce(fixture.execution, &support::id("ses_alpha")).await;
        runtime.resume_admitted().await.unwrap();
    };
    for id in ["docs", "tests"] {
        let tracked = call(&runtime, master, json!({"action":"track","kind":"responsibility","objective":id,"acceptance":"Current with release","workID":id})).await.unwrap();
        let task = tracked["item"]["checkTaskID"].as_str().unwrap();
        run(task).await;
        call(
            &runtime,
            master,
            json!({"action":"link","workID":id,"revision":1,"taskID":task}),
        )
        .await
        .unwrap();
        let result = call(&runtime, master, json!({"action":"resolve","workID":id,"revision":2,"outcome":"verified","taskID":task,"evidence":"Compared release files"})).await.unwrap();
        assert_eq!(result["item"]["state"], "watching");
    }
    runtime.review_work(100).await.unwrap();
    assert_eq!(fixture.script.drains(master), 0);
    let examples = call(&runtime, master, json!({"action":"track","kind":"responsibility","objective":"Verify examples","acceptance":"Examples execute","workID":"examples"})).await.unwrap();
    run("msg_change").await;
    let check = examples["item"]["checkTaskID"].as_str().unwrap();
    run(check).await;
    assert!(
        call(
            &runtime,
            master,
            json!({"action":"link","workID":"examples","revision":1,"taskID":"msg_change"})
        )
        .await
        .is_err()
    );
    call(
        &runtime,
        master,
        json!({"action":"link","workID":"examples","revision":1,"taskID":check}),
    )
    .await
    .unwrap();
    call(&runtime, master, json!({"action":"resolve","workID":"examples","revision":2,"outcome":"verified","taskID":check,"evidence":"Examples ran on current revision"})).await.unwrap();
    runtime.review_work(200).await.unwrap();
    support::quiesce(fixture.execution, &support::id(master)).await;
    assert_eq!(fixture.script.drains(master), 1);
    let result = call(&runtime, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(result["items"][2]["state"], "watching");
    for item in &result["items"].as_array().unwrap()[..2] {
        assert_eq!(item["state"], "ready");
        assert_eq!(item["occurrence"], 2);
    }
    fixture
        .script
        .failing
        .lock()
        .unwrap()
        .insert("ses_alpha".into());
    let failed = result["items"][0]["checkTaskID"].as_str().unwrap();
    run(failed).await;
    call(
        &runtime,
        master,
        json!({"action":"link","workID":"docs","revision":4,"taskID":failed}),
    )
    .await
    .unwrap();
    assert!(call(&runtime, master, json!({"action":"resolve","workID":"docs","revision":5,"outcome":"verified","taskID":failed,"evidence":"Unverified claim"})).await.is_err());
    call(&runtime, master, json!({"action":"resolve","workID":"docs","revision":5,"outcome":"blocked","evidence":"Needs a decision"})).await.unwrap();
    call(
        &runtime,
        master,
        json!({"action":"prioritize","workID":"tests","revision":4,"priority":5}),
    )
    .await
    .unwrap();
    let list = call(&runtime, master, json!({"action":"work"}))
        .await
        .unwrap();
    assert_eq!(list["items"][0]["workID"], "tests");
    assert_eq!(list["items"][1]["state"], "blocked");
    assert_eq!(
        list["items"][0]["checkTaskID"],
        result["items"][1]["checkTaskID"]
    );
    let retry = call(&runtime,master,json!({"action":"resolve","workID":"docs","revision":6,"outcome":"rework","evidence":"Release available"})).await.unwrap();
    assert_ne!(retry["item"]["checkTaskID"], failed);
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
#[ignore = "local synthetic scheduling measurement"]
async fn concurrent_project_sends() {
    const MEMBERS: [&str; 8] = [
        "ses_a", "ses_b", "ses_c", "ses_d", "ses_e", "ses_f", "ses_g", "ses_h",
    ];
    let fixture = support::fixture(MEMBERS).await;
    fixture
        .store
        .submit(|tx| {
            for i in 0..2048 {
                SessionTable::insert(tx, &support::record::record(&format!("ses_unrelated_{i}")))?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    fixture.coordination.activate(&fixture.group.id).unwrap();
    let project = Arc::new(Project {
        runtime: Arc::new(OnceLock::from(fixture.runtime())),
    });
    for round in 0..5 {
        let barrier = Arc::new(Barrier::new(MEMBERS.len()));
        let mut agents = ycoding_core::exec::JoinSet::new();
        for name in MEMBERS {
            let session = support::id(name);
            let wake = Arc::new(WaitQueue::new());
            let signal = wake.clone();
            let started = fixture
                .feed
                .subscribe_types(
                    Scope::Session(session.clone()),
                    &["session.execution.started.1"],
                    move || signal.wake(),
                )
                .unwrap();
            let project = project.clone();
            let barrier = barrier.clone();
            let execution = fixture.execution;
            agents.spawn(async move {
                let request = parse_json(&format!(r#"{{"action":"send","sessionID":"{name}","text":"Synthetic turn","messageID":"msg_{name}_{round}"}}"#)).unwrap();
                let context = Context::new("ses_master", "test", "msg_master", "call_send").unwrap();
                barrier.wait().await;
                let sent = Instant::now();
                let observe = async {
                    let _ = wake.wait().await;
                    assert!(started.next().unwrap().is_some());
                    sent.elapsed().as_micros()
                };
                let (response, start_us) = futures_util::join!(project.settle(request, context), observe);
                response.unwrap();
                support::quiesce(execution, &session).await;
                (name, start_us)
            });
        }
        let mut samples = Vec::new();
        while let Some(agent) =
            ycoding_core::exec::timeout(Duration::from_secs(30), agents.join_next())
                .await
                .unwrap()
        {
            samples.push(agent.unwrap());
        }
        samples.sort_by_key(|(name, _)| *name);
        eprintln!("round={round} send_to_observed_start_us={samples:?}");
    }
    for name in MEMBERS {
        assert_eq!(fixture.script.drains(name), 5);
    }
    fixture.execution.shutdown().await.unwrap();
}

#[compio::test]
async fn board_handoffs_are_published_without_replaying_the_group_history() {
    use ycoding_core::coordination::Service;
    use ycoding_schema::{DomainEncode, coordination::OwnerChangedData};
    use ycoding_store::session::{NewEvent, append};
    let mut fixture = support::fixture(["ses_alpha"]).await;
    let group = fixture.group.clone();
    let id = group.id.clone();
    fixture
        .store
        .submit(move |tx| {
            for seq in 0..128 {
                let mut child = support::record::record(&format!("ses_idle_{seq}"));
                child.parent_id = Some("ses_master".into());
                SessionTable::insert(tx, &child)?;
            }
            for seq in 0..256 {
                let data = OwnerChangedData {
                    group_id: group.id.clone(),
                    revision: group.revision,
                    session_id: support::id("ses_alpha"),
                    owner_session_id: (seq % 2 == 0).then(|| support::id("ses_master")),
                    reason: None,
                };
                append(
                    tx,
                    &NewEvent {
                        id: format!("evt_owner_{seq}").into(),
                        aggregate_id: group.id.as_lossless().clone(),
                        created: seq + 1,
                        type_: "coordination.member.owner.changed.1".into(),
                        data: data.encode(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let statement = fixture.store.read_statement(usize::MAX);
    fixture.coordination = Service::new(statement.client().clone(), fixture.feed.clone());
    let runtime = fixture.runtime();
    let before = statement.usage().rows;
    for _ in 0..2 {
        let board = runtime.board(&id).await.unwrap();
        assert_eq!(board.handoffs.len(), 256);
        assert_eq!(
            board.handoffs[255].from_session_id,
            Some(support::id("ses_master"))
        );
        assert_eq!(board.handoffs[255].to_session_id, None);
    }
    let reads = statement.usage().rows - before;
    *fixture.waits.1.lock().unwrap() = Some(Arc::new(Barrier::new(2)));
    let info = ycoding_core::exec::timeout(Duration::from_secs(2), runtime.get(&id)).await;
    fixture.execution.shutdown().await.unwrap();
    assert!(reads < 64, "two Board reads loaded {reads} rows");
    let info = info
        .expect("master and member should make progress independently")
        .unwrap();
    assert_eq!(info.master.session_id, support::id("ses_master"));
    assert_eq!(info.members[0].session_id, support::id("ses_alpha"));
}
