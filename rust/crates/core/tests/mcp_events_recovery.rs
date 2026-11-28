mod mcp_events_support;

use mcp_events_support::Fixture;
use serde_json::json;
use std::time::Duration;
use ycoding_core::event_feed::Feed;
use ycoding_store::mcp_events::OutboxTable;

#[tokio::test]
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
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.service.status().await {
            tokio::task::yield_now().await;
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
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if fixture.outbox()[0].delivered_at.is_some() && fixture.service.status().await {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.callback.deliveries().len(), 1);
    fixture.service.shutdown().await.unwrap();
}
