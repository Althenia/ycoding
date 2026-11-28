mod mcp_events_support;

use mcp_events_support::{Fixture, NOW};
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_core::event_feed::Feed;
use ycoding_store::mcp_events::OutboxTable;

#[tokio::test]
async fn delayed_head_does_not_starve_another_subscription_behind_a_full_page() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    fixture.subscribe("session.error").await;
    for n in 0..101 {
        fixture
            .capture(
                "session.work.completed.1",
                &format!("blocked_{n}"),
                json!({"sessionID":"ses_root"}),
            )
            .await;
    }
    fixture
        .capture(
            "session.execution.failed.1",
            "other",
            json!({"sessionID":"ses_root","error":{"type":"provider"}}),
        )
        .await;
    let mut first = fixture.outbox()[0].clone();
    first.next_attempt_at = NOW + 60_000;
    fixture
        .store
        .submit(move |tx| OutboxTable::put(tx, &first))
        .unwrap()
        .wait()
        .unwrap();
    fixture
        .service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !fixture.callback.deliveries().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let deliveries = fixture.callback.deliveries();
    assert_eq!(deliveries.len(), 1);
    let body: Value = serde_json::from_str(&deliveries[0].body).unwrap();
    assert_eq!(body["name"], "session.error");
    fixture.service.shutdown().await.unwrap();
}
