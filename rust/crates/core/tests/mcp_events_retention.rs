mod mcp_events_support;

use mcp_events_support::{DAY, Fixture, NOW};
use serde_json::json;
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
async fn worker_prunes_settled_history_after_retention_without_new_events() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    fixture
        .capture(
            "session.work.completed.1",
            "settled",
            json!({"sessionID":"ses_root"}),
        )
        .await;
    fixture.dispatch().await;
    let mut row = fixture.outbox()[0].clone();
    row.time_created = NOW - 7 * DAY + 300;
    fixture
        .store
        .submit(move |tx| OutboxTable::put(tx, &row))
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
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if fixture.outbox().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(fixture.subscriptions()[0].pruned_through > 0);
    service.shutdown().await.unwrap();
}
