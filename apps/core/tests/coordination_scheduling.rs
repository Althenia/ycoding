#[path = "session_support/record.rs"]
mod record;
#[allow(dead_code)]
#[path = "session_support/coordination_admission.rs"]
mod support;

use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Barrier, Notify};
use ycoding_core::{
    event_feed::Scope,
    tools::{builtin::project::Project, context::Context, registry::Tool},
};
use ycoding_schema::parse_json;
use ycoding_store::session::SessionTable;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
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
                SessionTable::insert(tx, &record::record(&format!("ses_unrelated_{i}")))?;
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
        let mut agents = tokio::task::JoinSet::new();
        for name in MEMBERS {
            let session = support::id(name);
            let wake = Arc::new(Notify::new());
            let signal = wake.clone();
            let started = fixture
                .feed
                .subscribe_types(
                    Scope::Session(session.clone()),
                    &["session.execution.started.1"],
                    move || signal.notify_one(),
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
                    wake.notified().await;
                    assert!(started.next().unwrap().is_some());
                    sent.elapsed().as_micros()
                };
                let (response, start_us) = tokio::join!(project.settle(request, context), observe);
                response.unwrap();
                support::quiesce(execution, &session).await;
                (name, start_us)
            });
        }
        let mut samples = Vec::new();
        while let Some(agent) = tokio::time::timeout(Duration::from_secs(30), agents.join_next())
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
