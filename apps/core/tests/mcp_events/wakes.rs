use crate::support::{Callback, Fixture};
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
    started: maitake_sync::WaitQueue,
    release: maitake_sync::WaitQueue,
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
                self.started.wake();
                let _ = self.release.wait().await;
            }
            self.callback.send(request, cancellation).await
        })
    }
}

#[compio::test]
async fn notifications_arriving_during_delivery_are_not_lost() {
    let fixture = Fixture::new();
    fixture.subscribe("session.completed").await;
    let callback = Arc::new(PausedCallback {
        callback: fixture.callback.clone(),
        started: maitake_sync::WaitQueue::new(),
        release: maitake_sync::WaitQueue::new(),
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
    ycoding_core::exec::timeout(Duration::from_secs(3), callback.started.wait())
        .await
        .unwrap()
        .unwrap();
    for n in 0..2 {
        service
            .capture(crate::support::event(
                "session.work.completed.1",
                &format!("during_{n}"),
                json!({"sessionID":"ses_root"}),
            ))
            .await
            .unwrap();
    }
    callback.release.wake();
    ycoding_core::exec::timeout(Duration::from_secs(3), async {
        loop {
            if fixture.callback.deliveries().len() == 3 {
                break;
            }
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .unwrap();
    service.shutdown().await.unwrap();
}
