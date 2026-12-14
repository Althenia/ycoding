#[allow(dead_code)]
#[path = "session_support/coordination_admission.rs"]
mod support;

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

#[compio::test]
async fn due_work_does_not_wake_a_master_with_held_input_or_revive_cancelled_work() {
    use serde_json::json;
    use ycoding_schema::{event, session_delivery::Delivery, session_pending};
    if isolated_work_test() {
        return;
    }
    let fixture = support::fixture(["ses_alpha"]).await;
    let runtime = fixture.runtime();
    let master = "ses_master";
    let id = support::id(master);
    fixture.coordination.activate(&fixture.group.id).unwrap();
    call(&runtime, master, json!({"action":"track","workID":"reports","kind":"assignment","objective":"Prepare reports","acceptance":"Open the reports"})).await.unwrap();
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
