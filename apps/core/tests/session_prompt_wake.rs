use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use ycoding_core::session::{
    execution::{Execution, Locations, Runner},
    pending::Request,
    run_coordinator::{DrainRequest, Error, RunFuture},
    store::Service,
};
use ycoding_core::ycoding_store::session::NewEvent;
use ycoding_schema::{
    DomainDecode, ObjectEncoder, parse_json, session, session_message, session_pending,
};

#[path = "session_support/mod.rs"]
mod support;

struct TestLocations {
    runner: Arc<TestRunner>,
}

impl Locations for TestLocations {
    fn get(&self, _session: &session::Info) -> Result<Arc<dyn Runner>, Error> {
        Ok(self.runner.clone())
    }
}

struct TestRunner {
    drains: mpsc::UnboundedSender<(session::Id, bool)>,
    store: Service,
    promote_only: Arc<Mutex<bool>>,
}

impl Runner for TestRunner {
    fn drain(&self, request: DrainRequest) -> RunFuture {
        let drains = self.drains.clone();
        let store = self.store.clone();
        let promote_only = *self.promote_only.lock().unwrap();
        Box::pin(async move {
            drains
                .send((request.session_id.clone(), request.force))
                .unwrap();
            store.promote_steers(&request.session_id, 40).await?;
            if !promote_only {
                let unconsumed = store
                    .transcript(&request.session_id)?
                    .into_iter()
                    .filter_map(|message| match message {
                        session_message::Info::User(user) if user.time.consumed.is_none() => {
                            Some(user.id)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                if !unconsumed.is_empty() {
                    let event_id = format!(
                        "evt_consumed_{}",
                        unconsumed[0].as_lossless().to_utf8().unwrap()
                    );
                    store
                        .publish(NewEvent {
                            id: event_id.into(),
                            aggregate_id: request.session_id.as_lossless().clone(),
                            created: 50,
                            type_: "session.input.consumed.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &request.session_id)
                                .field("inputIDs", &unconsumed)
                                .finish(),
                        })
                        .await?;
                }
            }
            Ok(())
        })
    }
}

fn prompt_request(session_id: &session::Id, id: &str, text: &str, created: i64) -> Request {
    Request {
        id: session_message::Id::new(id).unwrap(),
        session_id: session_id.clone(),
        input: session_pending::Message::decode(
            &parse_json(&format!(
                r#"{{"type":"user","data":{{"text":"{text}"}},"delivery":"steer"}}"#
            ))
            .unwrap(),
        )
        .unwrap(),
        event_id: ycoding_schema::event::Id::new(format!("evt_{id}_{created}")).unwrap(),
        created,
    }
}

#[tokio::test]
async fn two_phase_prompt_wake_promoted_retry_and_wake_error_propagation() {
    let store = support::store();
    let service = Service::new(store.client());
    let (drains, mut receiver) = mpsc::unbounded_channel();
    let promote_only = Arc::new(Mutex::new(false));
    let runner = Arc::new(TestRunner {
        drains,
        store: service.clone(),
        promote_only: promote_only.clone(),
    });
    let execution = Execution::install(
        service.clone(),
        Arc::new(TestLocations { runner }),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();
    let id = session::Id::new("ses_one").unwrap();

    let first = prompt_request(&id, "msg_two_phase", "ping", 10);
    let admitted = execution.prompt(first.clone(), Some(false)).await.unwrap();
    assert_eq!(admitted.id.as_str(), Some("msg_two_phase"));
    assert!(execution.active().is_empty());
    assert!(receiver.try_recv().is_err());
    assert_eq!(service.pending_list(&id).unwrap().len(), 1);

    let woken = execution
        .prompt(prompt_request(&id, "msg_two_phase", "ping", 11), Some(true))
        .await
        .unwrap();
    assert_eq!(woken.admitted_seq, admitted.admitted_seq);
    assert_eq!(
        timeout(Duration::from_secs(3), receiver.recv())
            .await
            .expect("phase-2 wake must start a drain instead of short-circuiting")
            .unwrap(),
        (id.clone(), false)
    );
    timeout(Duration::from_secs(3), execution.await_idle(&id))
        .await
        .unwrap();
    assert!(service.pending_list(&id).unwrap().is_empty());
    let Some((_, session_message::Info::User(user))) = service
        .message(&session_message::Id::new("msg_two_phase").unwrap())
        .unwrap()
    else {
        panic!("expected promoted user message");
    };
    assert!(
        user.time.consumed.is_some(),
        "prompt must transition to consumed after wake"
    );

    let consumed_log_len = service.log(&id, None, 100).unwrap().events.len();
    for resume in [None, Some(true), Some(false)] {
        let retried = execution
            .prompt(prompt_request(&id, "msg_two_phase", "ping", 12), resume)
            .await
            .unwrap();
        assert_eq!(retried, admitted);
    }
    assert!(execution.active().is_empty());
    assert!(
        receiver.try_recv().is_err(),
        "retrying an already-consumed prompt must not wake an idle session"
    );
    assert_eq!(
        service.log(&id, None, 100).unwrap().events.len(),
        consumed_log_len,
        "retrying an already-consumed prompt must not emit new lifecycle events"
    );

    *promote_only.lock().unwrap() = true;
    execution
        .prompt(
            prompt_request(&id, "msg_promoted_retry", "retry me", 20),
            Some(true),
        )
        .await
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), receiver.recv())
            .await
            .unwrap()
            .unwrap(),
        (id.clone(), false)
    );
    timeout(Duration::from_secs(3), execution.await_idle(&id))
        .await
        .unwrap();
    assert!(service.pending_list(&id).unwrap().is_empty());
    let Some((_, session_message::Info::User(unconsumed))) = service
        .message(&session_message::Id::new("msg_promoted_retry").unwrap())
        .unwrap()
    else {
        panic!("expected promoted unconsumed user message");
    };
    assert!(unconsumed.time.consumed.is_none());

    *promote_only.lock().unwrap() = false;
    execution
        .prompt(
            prompt_request(&id, "msg_promoted_retry", "retry me", 21),
            Some(true),
        )
        .await
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), receiver.recv())
            .await
            .expect("retrying a promoted unconsumed prompt must trigger a forced drain")
            .unwrap(),
        (id.clone(), true)
    );
    timeout(Duration::from_secs(3), execution.await_idle(&id))
        .await
        .unwrap();
    let Some((_, session_message::Info::User(consumed))) = service
        .message(&session_message::Id::new("msg_promoted_retry").unwrap())
        .unwrap()
    else {
        panic!("expected consumed user message after retry");
    };
    assert!(consumed.time.consumed.is_some());

    execution
        .prompt(
            prompt_request(&id, "msg_closed_wake", "after shutdown", 30),
            Some(false),
        )
        .await
        .unwrap();
    execution.shutdown().await.unwrap();
    assert_eq!(
        execution
            .prompt(prompt_request(&id, "msg_two_phase", "ping", 13), Some(true),)
            .await
            .unwrap(),
        admitted
    );
    let failed = execution
        .prompt(
            prompt_request(&id, "msg_closed_wake", "after shutdown", 31),
            Some(true),
        )
        .await;
    assert!(
        matches!(failed, Err(Error::Closed)),
        "wake failure must be surfaced to caller instead of returning Ok(receipt), got {failed:?}"
    );
}
