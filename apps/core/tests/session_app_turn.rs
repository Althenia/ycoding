#[path = "session_support/mod.rs"]
mod support;

use maitake_sync::Semaphore;
use std::{sync::Arc, time::Duration};
use ycoding_core::session::{
    execution::{Execution, Locations, Runner},
    pending::Request,
    run_coordinator::{DrainRequest, Error, RunFuture},
    store::Service,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, event, parse_json, session, session_message,
    session_pending,
};

struct ScriptedRunner {
    started: async_channel::Sender<()>,
    release: Arc<Semaphore>,
    sessions: Service,
}

impl Locations for ScriptedRunner {
    fn get(&self, _: &session::Info) -> Result<Arc<dyn Runner>, Error> {
        Ok(Arc::new(Self {
            started: self.started.clone(),
            release: self.release.clone(),
            sessions: self.sessions.clone(),
        }))
    }
}

impl Runner for ScriptedRunner {
    fn drain(&self, request: DrainRequest) -> RunFuture {
        let store = self.sessions.clone();
        let started = self.started.clone();
        let release = self.release.clone();
        Box::pin(async move {
            started.try_send(()).unwrap();
            release.acquire(1).await.unwrap().forget();
            store.promote_steers(&request.session_id, 40).await?;
            Ok(())
        })
    }
}

fn input(id: &session::Id, suffix: &str) -> Request {
    Request {
        id:session_message::Id::new(format!("msg_{suffix}")).unwrap(),
        session_id:id.clone(),
        input:session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"Please continue","metadata":{"appServerTurnID":"msg_forged"}},"delivery":"steer"}"#).unwrap()).unwrap(),
        event_id:event::Id::new(format!("evt_{suffix}")).unwrap(),
        created:10,
    }
}

#[compio::test]
async fn only_the_exact_native_turn_can_admit_steers_or_interrupt_its_runner() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    let directory = sessions
        .get(&id)
        .unwrap()
        .unwrap()
        .location
        .directory
        .as_lossless()
        .clone();
    let (started, drains) = async_channel::unbounded();
    let runner = Arc::new(ScriptedRunner {
        started,
        release: Arc::new(Semaphore::new(0)),
        sessions: sessions.clone(),
    });
    let execution = Execution::install(
        sessions.clone(),
        runner.clone(),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();

    let one = input(&id, "turn_one");
    let first = one.id.clone();
    assert!(matches!(
        execution
            .admit_app_turn(one.clone(), "/different".into(), None)
            .await,
        Err(Error::TurnConflict(_))
    ));
    assert!(sessions.pending_list(&id).unwrap().is_empty());
    execution
        .admit_app_turn(one.clone(), directory.clone(), None)
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), drains.recv())
        .await
        .unwrap()
        .unwrap();
    execution
        .admit_app_turn(one, directory.clone(), None)
        .await
        .unwrap();
    assert!(matches!(
        execution
            .admit_app_turn(input(&id, "second"), directory.clone(), None)
            .await,
        Err(Error::TurnConflict(_))
    ));

    let stale = session_message::Id::new("msg_previous_turn").unwrap();
    assert!(matches!(
        execution
            .admit_app_turn(
                input(&id, "stale_steer"),
                directory.clone(),
                Some(stale.clone())
            )
            .await,
        Err(Error::TurnConflict(_))
    ));
    assert!(matches!(
        execution.interrupt_app_turn(&id, &directory, &stale).await,
        Err(Error::TurnConflict(_))
    ));
    assert!(execution.is_active(&id));
    let steer = input(&id, "steer");
    execution
        .admit_app_turn(steer.clone(), directory.clone(), Some(first.clone()))
        .await
        .unwrap();
    execution
        .admit_app_turn(steer, directory.clone(), Some(first.clone()))
        .await
        .unwrap();
    let pending = sessions.pending_list(&id).unwrap();
    assert_eq!(pending.len(), 2);
    for row in pending {
        assert_eq!(
            session_pending::UserData::decode(&row.data)
                .unwrap()
                .metadata
                .unwrap()
                .get(&"appServerTurnID".into()),
            Some(&first.encode())
        );
    }
    runner.release.add_permits(1);
    ycoding_core::exec::timeout(Duration::from_secs(5), execution.await_idle(&id))
        .await
        .unwrap();
    assert!(sessions.pending_list(&id).unwrap().is_empty());

    let two = input(&id, "turn_two");
    let second = two.id.clone();
    execution
        .admit_app_turn(two, directory.clone(), None)
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), drains.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        execution.interrupt_app_turn(&id, &directory, &first).await,
        Err(Error::TurnConflict(_))
    ));
    assert!(execution.is_active(&id));
    execution
        .admit_app_turn(
            input(&id, "interrupt_steer"),
            directory.clone(),
            Some(second.clone()),
        )
        .await
        .unwrap();
    let other = input(&id, "ordinary_pending");
    let other_id = other.id.clone();
    execution.prompt(other, Some(false)).await.unwrap();
    ycoding_core::exec::timeout(
        Duration::from_secs(5),
        execution.interrupt_app_turn(&id, &directory, &second),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!execution.is_active(&id));
    let pending = sessions.pending_list(&id).unwrap();
    assert_eq!(
        pending.len(),
        1,
        "Only the unrelated pending input should remain"
    );
    assert_eq!(pending[0].id, *other_id.as_lossless());
    let events = sessions.log(&id, None, 100).unwrap();
    let transitions = events
        .events
        .iter()
        .filter_map(|entry| {
            let event = &entry.event.0;
            let name = event
                .event_type
                .as_str()
                .filter(|name| name.starts_with("session.execution."))?;
            let data = event.data.encode();
            let JsonValue::Object(data) = data else {
                panic!("Expected an event object")
            };
            let turn = data.get(&"appServerTurnID".into()).cloned();
            Some((name, turn))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        transitions,
        vec![
            ("session.execution.started", Some(first.encode())),
            ("session.execution.succeeded", Some(first.encode())),
            ("session.execution.started", Some(second.encode())),
            ("session.execution.interrupted", Some(second.encode())),
        ]
    );
    execution.shutdown().await.unwrap();
}
