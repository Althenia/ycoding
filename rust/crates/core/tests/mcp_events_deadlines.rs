mod mcp_events_support;

use mcp_events_support::{Fixture, NOW};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::{
    event_feed::Feed,
    mcp_events::{Dependencies, Secrets, Service, secret_box::SecretBox},
};
use ycoding_store::mcp_events::OutboxTable;

#[tokio::test]
async fn oldest_pending_retry_controls_delivery_deadline_and_order() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    for n in 0..2 {
        fixture
            .capture(
                "session.work.completed.1",
                &format!("source_{n}"),
                json!({"sessionID":"ses_root"}),
            )
            .await;
    }
    let mut first = fixture.outbox()[0].clone();
    let first_id = first.id.clone();
    let second_id = fixture.outbox()[1].id.clone();
    first.next_attempt_at = NOW + 2_000;
    fixture
        .store
        .submit(move |tx| OutboxTable::put(tx, &first))
        .unwrap()
        .wait()
        .unwrap();
    let start = Instant::now();
    let service = Arc::new(Service::new(Dependencies {
        store: fixture.store.client(),
        authorization: fixture.authority.clone(),
        transport: fixture.callback.clone(),
        secrets: Secrets::Memory(Arc::new(SecretBox::new([92; 32]))),
        clock: Arc::new(move || NOW + start.elapsed().as_millis() as i64),
    }));
    service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fixture.callback.deliveries().is_empty());
    let result = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if fixture.callback.deliveries().len() == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(result.is_ok());
    let deliveries = fixture.callback.deliveries();
    let first: Value = serde_json::from_str(&deliveries[0].body).unwrap();
    let second: Value = serde_json::from_str(&deliveries[1].body).unwrap();
    assert_eq!(first["eventId"], first_id.as_str().unwrap());
    assert_eq!(second["eventId"], second_id.as_str().unwrap());
    service.shutdown().await.unwrap();
}
