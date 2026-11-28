mod mcp_events_support;

use mcp_events_support::{Callback, Fixture};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    event_feed::Feed,
    mcp_events::{
        Cancellation, Dependencies, HttpRequest, HttpResponse, ResultFuture, Secrets, Service,
        Transport, secret_box::SecretBox,
    },
};

struct PausedCallback {
    callback: Arc<Callback>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    first: AtomicBool,
}

impl Transport for PausedCallback {
    fn send(
        &self,
        request: HttpRequest,
        cancellation: Cancellation,
    ) -> ResultFuture<'_, HttpResponse> {
        Box::pin(async move {
            if !request.body.contains("\"verification\"")
                && self.first.swap(false, Ordering::AcqRel)
            {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.callback.send(request, cancellation).await
        })
    }
}

#[tokio::test]
async fn notifications_arriving_during_delivery_are_not_lost() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    let callback = Arc::new(PausedCallback {
        callback: fixture.callback.clone(),
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        first: AtomicBool::new(true),
    });
    let service = Arc::new(Service::new(Dependencies {
        store: fixture.store.client(),
        authorization: fixture.authority.clone(),
        transport: callback.clone(),
        secrets: Secrets::Memory(Arc::new(SecretBox::new([92; 32]))),
        clock: {
            let clock = fixture.clock.clone();
            Arc::new(move || clock.load(Ordering::Acquire))
        },
    }));
    fixture
        .capture(
            "session.work.completed.1",
            "initial",
            json!({"sessionID":"ses_root"}),
        )
        .await;
    service
        .start(Feed::attach(&fixture.store.client()))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), callback.started.notified())
        .await
        .unwrap();
    for n in 0..2 {
        service
            .capture(mcp_events_support::event(
                "session.work.completed.1",
                &format!("during_{n}"),
                json!({"sessionID":"ses_root"}),
            ))
            .await
            .unwrap();
    }
    callback.release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if fixture.callback.deliveries().len() == 3 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    service.shutdown().await.unwrap();
}
