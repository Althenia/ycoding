mod mcp_events_support;

use mcp_events_support::{Fixture, NOW};
use std::time::Duration;
use ycoding_core::event_feed::{Data, Ephemeral, Feed};

#[tokio::test]
async fn shutdown_drains_already_published_feed_items_into_the_outbox() {
    let fixture = Fixture::new();
    fixture.subscribe("session.question.changed").await;
    let feed = Feed::attach(&fixture.store.client());
    fixture.service.start(feed.clone()).unwrap();
    feed.publish(Ephemeral {
        id: "question_before_shutdown".into(),
        created: NOW,
        session: None,
        location: None,
        metadata: None,
        data: Data::decode(
            "question.asked",
            &ycoding_schema::parse_json(
                r#"{"id":"que_pending","sessionID":"ses_root","questions":[]}"#,
            )
            .unwrap(),
        )
        .unwrap(),
    });
    tokio::time::timeout(Duration::from_secs(3), fixture.service.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fixture.outbox().len(), 1);
    assert_eq!(
        fixture.outbox()[0].name.as_str(),
        Some("session.question.changed")
    );
}
