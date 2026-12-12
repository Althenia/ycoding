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
