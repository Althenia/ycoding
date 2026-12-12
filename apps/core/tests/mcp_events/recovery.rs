use crate::support::{Fixture, NOW};
use serde_json::json;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use ycoding_core::{
    event_feed::Feed,
    mcp_events::{CONSUMER, Dependencies, Secrets, Service, secret_box::SecretBox},
};
use ycoding_schema::parse_json;
use ycoding_store::{
    analytics::facts,
    mcp_events::OutboxTable,
    session::{NewEvent, append},
};

#[compio::test]
async fn worker_recovers_after_a_delivery_service_error_without_a_new_event() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    fixture
        .capture(
            "session.work.completed.1",
            "source",
            json!({"sessionID":"ses_root"}),
        )
        .await;
    let original = fixture.outbox()[0].clone();
    let mut invalid = original.clone();
    invalid.name = "unknown-event".into();
    fixture
        .store
        .submit(move |tx| OutboxTable::put(tx, &invalid))
        .unwrap()
        .wait()
        .unwrap();

    assert!(fixture.service.status().await);
    fixture
        .service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        while fixture.service.status().await {
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(fixture.callback.deliveries().is_empty());

    fixture
        .store
        .submit(move |tx| OutboxTable::put(tx, &original))
        .unwrap()
        .wait()
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        loop {
            if fixture.outbox()[0].delivered_at.is_some() && fixture.service.status().await {
                break;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.callback.deliveries().len(), 1);
    fixture.service.shutdown().await.unwrap();
}

#[compio::test]
async fn worker_catches_up_durable_events_committed_while_stopped_from_cursor() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    fixture
        .service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        loop {
            let pos = facts::position(&fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
            if pos.high_water > 0 && pos.cursor == pos.high_water {
                break;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .unwrap();
    fixture.service.shutdown().await.unwrap();

    let before = facts::position(&fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(before.cursor, before.high_water);

    fixture
        .store
        .submit(|tx| {
            append(
                tx,
                &NewEvent {
                    id: "evt_mcp_crash_completed".into(),
                    aggregate_id: "ses_root".into(),
                    created: NOW,
                    type_: "session.work.completed.1".into(),
                    data: parse_json(r#"{"sessionID":"ses_root"}"#).unwrap(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let during = facts::position(&fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(during.cursor, before.cursor);
    assert!(during.high_water > during.cursor);
    assert!(fixture.outbox().is_empty());

    let restarted = Arc::new(Service::new(Dependencies {
        store: fixture.store.client(),
        authorization: fixture.authority.clone(),
        transport: fixture.callback.clone(),
        secrets: Secrets::Memory(Arc::new(SecretBox::new([92; 32]))),
        clock: {
            let clock = fixture.clock.clone();
            Arc::new(move || clock.load(Ordering::Acquire))
        },
    }));
    restarted
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        loop {
            let pos = facts::position(&fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
            if fixture.outbox().len() == 1 && pos.cursor == pos.high_water {
                break;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .unwrap();

    let after = facts::position(&fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(after.cursor, after.high_water);
    assert_eq!(after.cursor, during.high_water);
    assert_eq!(fixture.outbox().len(), 1);
    assert_eq!(fixture.outbox()[0].name.as_str(), Some("session.completed"));
    assert_eq!(fixture.outbox()[0].session_id.as_str(), Some("ses_root"));
    restarted.shutdown().await.unwrap();
}
