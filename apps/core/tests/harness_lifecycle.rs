#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod flow;

use flow::{
    REJECTED, Reply, Root, TEXT, admit, file_store, local, registry, server, server_replies,
    server_status,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    harness::{
        Engine, Event as Saved, Events, Ledger, Pending, Reflector, Trigger, engine::Reflection,
    },
    session::{
        run_coordinator::{Coordinator, Error as RunError, InterruptReason},
        runner::{Local, harness_hooks::Hooks},
        store::Service,
    },
};
use ycoding_schema::{DomainDecode, JsonPath, LosslessString, ObjectDecoder, session};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart,
    session::{Event, EventTable},
    tuple_key,
};

const SESSION: &str = "ses_one";
const BEFORE: &str = "session.harness.before.1";
const AFTER: &str = "session.harness.after.1";
const INPUT: &str = "Private fixture input, for the model only";

#[derive(Default)]
struct Harness {
    reflections: AtomicUsize,
}

impl Reflector for Harness {
    fn request(&self, _: &str, _: &Trigger) -> String {
        self.reflections.fetch_add(1, Ordering::SeqCst);
        String::new()
    }

    fn reflect<'a>(
        &'a self,
        _: &'a session::Id,
        _: &'a str,
        _: String,
    ) -> Pending<'a, Option<Reflection>> {
        Box::pin(async { Ok(None) })
    }
}

impl Events for Harness {
    fn emit(&self, _: Saved) {
        panic!("a run without a contrast saves no lesson")
    }
}

fn enabled(runner: Local, harness: Arc<Harness>, root: &Root) -> Local {
    assert!(runner.install_harness(Hooks::new(Engine::new(
        Arc::new(Ledger::new(root.0.join("harness"))),
        harness.clone(),
        harness,
    ))));
    runner
}

fn events(store: &Client) -> Vec<Event> {
    let prefix = tuple_key(&[KeyPart::String(&SESSION.into())]);
    store
        .snapshot()
        .unwrap()
        .index_range::<EventTable>(
            "event_aggregate_seq_idx",
            IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 100,
            },
        )
        .unwrap()
        .into_iter()
        .map(|event| event.record)
        .collect()
}

fn pairs(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|event| matches!(event.type_.as_str(), Some(BEFORE | AFTER)))
        .collect()
}

fn assert_pair(events: &[&Event], outcome: &str) -> String {
    assert_eq!(
        events
            .iter()
            .map(|event| event.type_.as_str().unwrap())
            .collect::<Vec<_>>(),
        [BEFORE, AFTER],
    );
    assert!(events[0].seq < events[1].seq);
    let path = JsonPath::default();
    let before = ObjectDecoder::new(&events[0].data, &path).unwrap();
    let after = ObjectDecoder::new(&events[1].data, &path).unwrap();
    let run = before
        .field::<LosslessString>("runID")
        .unwrap()
        .to_utf8()
        .unwrap();
    assert_eq!(
        after.field::<LosslessString>("runID").unwrap().as_str(),
        Some(run.as_str())
    );
    assert!(!run.is_empty() && run.len() <= 128 && !run.contains(SESSION) && !run.contains(INPUT));
    assert_eq!(
        after.field::<LosslessString>("outcome").unwrap().as_str(),
        Some(outcome)
    );
    for (event, fields) in [(events[0], 2), (events[1], 3)] {
        let data = ycoding_schema::JsonObject::decode(&event.data).unwrap();
        assert_eq!(data.len(), fields, "unexpected lifecycle fields: {data:?}");
        assert_eq!(
            ObjectDecoder::new(&event.data, &path)
                .unwrap()
                .field::<LosslessString>("sessionID")
                .unwrap()
                .as_str(),
            Some(SESSION)
        );
    }
    run
}

#[compio::test]
async fn harness_pairs_each_run_and_asks_nothing_without_a_contrast() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    let (endpoint, requests, server) = server(vec![TEXT, TEXT]).await;
    let harness = Arc::new(Harness::default());
    let runner = enabled(local(&store, &endpoint, registry()), harness.clone(), &root);
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    for name in ["first", "second"] {
        admit(&service, SESSION, name, INPUT, "steer").await;
        ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
            .await
            .unwrap()
            .unwrap();
    }
    let journal = events(&store.client());
    let lifecycle = pairs(&journal);
    assert_eq!(
        lifecycle.len(),
        4,
        "expected a pair for each completed runner invocation"
    );
    let first = assert_pair(&lifecycle[..2], "succeeded");
    let second = assert_pair(&lifecycle[2..], "succeeded");
    assert_ne!(first, second);
    for pair in lifecycle.as_chunks::<2>().0 {
        let steps = journal
            .iter()
            .filter(|event| pair[0].seq < event.seq && event.seq < pair[1].seq)
            .collect::<Vec<_>>();
        assert!(
            steps
                .iter()
                .any(|event| event.type_.as_str() == Some("session.step.started.1"))
        );
        assert!(
            steps
                .iter()
                .any(|event| event.type_.as_str() == Some("session.step.ended.1"))
        );
    }
    assert_eq!(harness.reflections.load(Ordering::SeqCst), 0);
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 2);
}

#[compio::test]
async fn interrupted_harness_run_keeps_its_after_event() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "interrupted", INPUT, "steer").await;
    let (release, held) = futures_channel::oneshot::channel();
    let (endpoint, requests, server) = server_replies(vec![Reply::Held(held, TEXT)]).await;
    let runner = enabled(
        local(&store, &endpoint, registry()),
        Arc::new(Harness::default()),
        &root,
    );
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    let (running, active_id) = (coordinator.clone(), id.clone());
    let task = ycoding_core::exec::spawn(async move { running.run(&active_id).await });
    ycoding_core::exec::timeout(Duration::from_secs(10), requests.recv())
        .await
        .unwrap()
        .unwrap();
    coordinator
        .interrupt(&id, InterruptReason::User)
        .await
        .unwrap();
    assert!(matches!(
        task.await.unwrap(),
        Err(RunError::Interrupted(InterruptReason::User))
    ));
    release.send(()).unwrap();
    server.await.unwrap();
    let journal = events(&store.client());
    let lifecycle = pairs(&journal);
    assert_pair(&lifecycle, "interrupted");
    assert!(journal.iter().any(
        |event| event.type_.as_str() == Some("session.step.failed.1")
            && event.seq < lifecycle[1].seq
    ));
    assert!(requests.try_recv().is_err());
}

#[compio::test]
async fn opted_out_runner_emits_no_harness_lifecycle_events() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "off", INPUT, "steer").await;
    let (endpoint, requests, server) = server(vec![TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint, registry())));
    let id = session::Id::new(SESSION).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
        .await
        .unwrap()
        .unwrap();
    assert!(!events(&store.client()).iter().any(|event| {
        event
            .type_
            .as_str()
            .unwrap()
            .starts_with("session.harness.")
    }));
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 1);
}

#[compio::test]
async fn failed_harness_run_records_a_bounded_failure() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "failed", INPUT, "steer").await;
    let (endpoint, requests, server) = server_status(vec![(400, REJECTED)]).await;
    let runner = enabled(
        local(&store, &endpoint, registry()),
        Arc::new(Harness::default()),
        &root,
    );
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    assert!(
        ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
            .await
            .unwrap()
            .is_err()
    );
    let journal = events(&store.client());
    assert_pair(&pairs(&journal), "failed");
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 1);
}
