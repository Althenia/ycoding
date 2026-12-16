use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::resources::{
    credential,
    model::quota::{Endpoints, Service},
};
use ycoding_schema::{DomainDecode, location, parse_json, provider, schema::NonNegativeInt};
use ycoding_store::{Metadata, Options, Store, native, resources::Secret};

#[compio::test]
async fn repeated_refresh_requests_coalesce_until_publication() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([40; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    service.request_preparation(&location, 2).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    for _ in 0..8 {
        service.request_refresh(&location, 2).unwrap();
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    assert!(
        service
            .publish(&views, &location, 2, &[], NonNegativeInt::new(1).unwrap())
            .await
            .unwrap()
    );
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn first_refresh_requests_one_preparation_wake() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([43; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    service.shutdown().await.unwrap();
}

type GateRequest = (String, oneshot::Sender<(u16, String)>);

struct GateServer {
    url: String,
    requests: async_channel::Receiver<GateRequest>,
    stop: oneshot::Sender<()>,
    task: ycoding_core::exec::TaskHandle<()>,
}

impl GateServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (send, requests) = async_channel::unbounded::<GateRequest>();
        let (stop, mut stopped) = oneshot::channel();
        let task = ycoding_core::exec::spawn_local(async move {
            let mut tasks = ycoding_core::exec::JoinSet::new();
            loop {
                let (mut socket, _) = futures_util::select! {
                    _ = (&mut stopped).fuse() => break,
                    accepted = listener.accept().fuse() => accepted.unwrap(),
                };
                let send = send.clone();
                tasks.spawn_local(async move {
                    let mut bytes = Vec::new();
                    while !bytes.ends_with(b"\r\n\r\n") {
                        let (count, byte) = socket.read(Vec::with_capacity(1)).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        bytes.push(byte[0]);
                    }
                    let (respond, response) = oneshot::channel();
                    let request = std::str::from_utf8(&bytes).unwrap().lines().next().unwrap().to_owned();
                    send.try_send((request, respond)).unwrap();
                    if let Ok((status, body)) = response.await {
                        let _ = socket
                            .write_all(
                                format!(
                                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                                .into_bytes(),
                            )
                            .await;
                    }
                });
            }
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        });
        Self {
            url,
            requests,
            stop,
            task,
        }
    }

    async fn next(&self, phase: &str, path: &str) -> oneshot::Sender<(u16, String)> {
        let (line, reply) =
            ycoding_core::exec::timeout(Duration::from_secs(5), self.requests.recv())
                .await
                .unwrap_or_else(|_| panic!("missing {phase} {path}"))
                .unwrap();
        assert_eq!(line, format!("GET {path} HTTP/1.1"));
        reply
    }

    async fn close(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

#[compio::test]
async fn in_flight_refresh_deduplicates_same_location_isolates_other_locations_and_survives_cancellation()
 {
    let server = GateServer::start().await;
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([44; 16], 1),
    )
    .unwrap();
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "cred_wake_test".into(),
            "openrouter".into(),
            Some("Work".into()),
            Secret::new(parse_json(r#"{"type":"key","key":"synthetic-key"}"#).unwrap()).unwrap(),
            1,
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let elapsed = clock.clone();
    let service = Service::new(
        credentials,
        Endpoints(BTreeMap::from([("openrouter".into(), server.url.clone())])),
    )
    .unwrap()
    .with_clock(Arc::new(move || {
        started + Duration::from_secs(elapsed.load(Ordering::SeqCst))
    }));
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    let loc_a =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic/a"}"#).unwrap()).unwrap();
    let loc_b =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic/b"}"#).unwrap()).unwrap();
    let loc_c =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic/c"}"#).unwrap()).unwrap();
    let providers = [provider::Id("openrouter".into())];
    let ok_body =
        r#"{"data":{"usage_daily":1.5,"limit":null,"limit_remaining":null,"is_free_tier":false}}"#;
    let credits_body = r#"{"data":{"total_credits":10,"total_usage":1.5}}"#;

    let wakes = Arc::new(AtomicUsize::new(0));
    let observed = wakes.clone();
    let _obs = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });

    service.request_refresh(&loc_a, 2).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    let publish_a = {
        let service = service.clone();
        let views = views.clone();
        let loc_a = loc_a.clone();
        let providers = providers.clone();
        ycoding_core::exec::spawn(async move {
            service
                .publish(
                    &views,
                    &loc_a,
                    2,
                    &providers,
                    NonNegativeInt::new(1_000).unwrap(),
                )
                .await
        })
    };
    let req_key = server.next("initial", "/key").await;

    for _ in 0..5 {
        service.request_refresh(&loc_a, 2).unwrap();
    }
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "duplicate refresh while in-flight must coalesce without extra wakes"
    );

    service.request_refresh(&loc_b, 2).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 2);

    req_key.send((200, ok_body.to_owned())).unwrap();
    let req_credits = server.next("initial", "/credits").await;
    req_credits.send((200, credits_body.to_owned())).unwrap();

    assert!(
        publish_a.await.unwrap().unwrap(),
        "refresh on another location must not discard location A publication"
    );
    assert!(service.read_prepared(&loc_a, 2).unwrap().is_some());

    let before_second_refresh = wakes.load(Ordering::SeqCst);
    service.request_refresh(&loc_a, 2).unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), before_second_refresh + 1);
    clock.store(400, Ordering::SeqCst);
    let mut cancelled_publish = ycoding_core::exec::spawn({
        let service = service.clone();
        let views = views.clone();
        let loc_a = loc_a.clone();
        let providers = providers.clone();
        async move {
            service
                .publish(
                    &views,
                    &loc_a,
                    2,
                    &providers,
                    NonNegativeInt::new(400_000).unwrap(),
                )
                .await
        }
    });
    let cancelled_req = server.next("cancel", "/key").await;
    cancelled_publish.abort();
    let _ = cancelled_publish.await;
    assert_eq!(wakes.load(Ordering::SeqCst), before_second_refresh + 1);
    cancelled_req.send((200, ok_body.to_owned())).unwrap();
    server
        .next("cancel", "/credits")
        .await
        .send((200, credits_body.to_owned()))
        .unwrap();
    let shared = service.list(&providers, false, 400_001).await;
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].updated_at.get(), 400_000);

    assert!(
        service.needs_publish(&loc_a, 2).unwrap(),
        "cancelled refresh must retain pending refresh demand"
    );
    let before_retry = wakes.load(Ordering::SeqCst);
    service.request_refresh(&loc_a, 2).unwrap();
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        before_retry,
        "retained pending refresh after cancellation must still coalesce"
    );

    clock.store(800, Ordering::SeqCst);
    let eviction_publish = {
        let service = service.clone();
        let views = views.clone();
        let loc_c = loc_c.clone();
        let providers = providers.clone();
        ycoding_core::exec::spawn(async move {
            service
                .publish(
                    &views,
                    &loc_c,
                    2,
                    &providers,
                    NonNegativeInt::new(800_000).unwrap(),
                )
                .await
        })
    };
    let evict_req_key = server.next("evict", "/key").await;
    service.retain_publications(&[(loc_a.clone(), 2)]);
    evict_req_key.send((200, ok_body.to_owned())).unwrap();
    let evict_req_credits = server.next("evict", "/credits").await;
    evict_req_credits
        .send((200, credits_body.to_owned()))
        .unwrap();
    assert!(
        !eviction_publish.await.unwrap().unwrap(),
        "evicted location must not commit after retain_publications"
    );
    assert!(service.read_prepared(&loc_c, 2).unwrap().is_none());

    service.shutdown().await.unwrap();
    server.close().await;
    store.shutdown().unwrap();
}
