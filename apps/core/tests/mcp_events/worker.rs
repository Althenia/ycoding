use crate::support::{Fixture, context, decode, encoded, subscription};
use serde_json::json;
use std::time::Duration;
use ycoding_core::{event_feed::Feed, mcp_events::Cancellation};

async fn wait_for_deliveries(fixture: &Fixture, count: usize, timeout: Duration) -> bool {
    ycoding_core::exec::timeout(timeout, async {
        loop {
            if fixture.callback.deliveries().len() >= count
                && fixture
                    .outbox()
                    .iter()
                    .filter(|row| row.delivered_at.is_some())
                    .count()
                    >= count
            {
                return;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .is_ok()
}

#[compio::test]
async fn worker_wakes_for_captured_and_replayed_events_after_becoming_idle() {
    let fixture = Fixture::new();
    let initial = fixture.subscribe("session.completed").await;
    fixture
        .capture(
            "session.work.completed.1",
            "initial",
            json!({"sessionID":"ses_root"}),
        )
        .await;
    let feed = Feed::attach(&fixture.store.client());
    fixture.service.start(feed).unwrap();
    assert!(wait_for_deliveries(&fixture, 1, Duration::from_secs(3)).await);

    fixture
        .capture(
            "session.work.completed.1",
            "next",
            json!({"sessionID":"ses_root"}),
        )
        .await;
    assert!(wait_for_deliveries(&fixture, 2, Duration::from_secs(3)).await);

    let mut replay = encoded(&subscription("session.completed", false));
    replay["cursor"] = encoded(&initial)["cursor"].clone();
    fixture
        .service
        .subscribe(context(), decode(replay), Cancellation::default())
        .await
        .unwrap();
    let replayed = ycoding_core::exec::timeout(Duration::from_secs(3), async {
        loop {
            if fixture.callback.deliveries().len() >= 4 {
                break;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .is_ok();
    assert!(replayed);
    fixture.service.shutdown().await.unwrap();
}

#[compio::test]
async fn worker_drains_more_than_one_dispatch_batch_at_startup() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    for n in 0..101 {
        fixture
            .capture(
                "session.work.completed.1",
                &format!("startup_{n}"),
                json!({"sessionID":"ses_root"}),
            )
            .await;
    }
    fixture
        .service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    let delivered = wait_for_deliveries(&fixture, 101, Duration::from_secs(10)).await;
    assert!(delivered);
    fixture.service.shutdown().await.unwrap();
}
