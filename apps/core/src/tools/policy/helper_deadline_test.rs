use super::{Events, Resolved, StreamInput, Streamed, consume};
use crate::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        model,
    },
    session::{provider_request, store::Service, usage_activity, usage_attribution::Attribution},
    test_support,
    tools::code_mode::Cancellation,
};
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use std::{
    collections::VecDeque,
    future::{Future, pending, poll_fn},
    io::Write,
    ops::Bound,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::Poll,
    time::Duration,
};
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, parse_json, session};
use ycoding_store::{IndexOrder, Store, resources, session::EventTable};

const BOUND: Duration = Duration::from_secs(3);
const TOKENS: &str = r#"{"input":11,"output":7,"reasoning":0,"cache":{"read":3,"write":2}}"#;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn dispatch(&self) -> tracing::Dispatch {
        let logs = self.clone();
        tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .without_time()
                .with_ansi(false)
                .with_target(false)
                .with_level(false)
                .with_writer(move || logs.clone())
                .finish(),
        )
    }

    fn assert_failure(&self, message: &str, category: &str) {
        let bytes = self.0.lock().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(text.lines().count(), 1, "one failure must be observable");
        let (logged_message, fields) = text.trim().split_once(" request_id=").unwrap();
        assert_eq!(logged_message, message);
        let (id, logged_category) = fields.split_once(" category=").unwrap();
        ycoding_schema::provider_request::Id::new(id).unwrap();
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        );
        assert_eq!(logged_category, format!("\"{category}\""));
    }
}

struct Script {
    events: VecDeque<llm::Event>,
    consumed: Arc<WaitQueue>,
    stopped: Arc<AtomicUsize>,
}

impl Events for Script {
    async fn next(&mut self) -> Result<Option<llm::Event>, ycoding_ai::Error> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        self.consumed.wake();
        pending().await
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }
}

struct World {
    generation: crate::generation_activity::Service,
    clock: Arc<dyn crate::session::runner::Clock>,
    store: Store,
    service: Service,
    session: session::Info,
    resolved: Resolved,
    agent: ycoding_schema::agent::Info,
    consumed: Arc<WaitQueue>,
    stopped: Arc<AtomicUsize>,
}

impl World {
    fn new() -> Self {
        let store = test_support::store();
        let service = Service::new(store.client());
        let mut catalog = Catalog::new(models_dev::normalize(
            &parse_json(
                r#"{"anthropic":{"id":"anthropic","name":"Synthetic","env":[],"npm":"@ai-sdk/anthropic","models":{"judge":{"id":"judge","name":"Judge","release_date":"2026-01-01","attachment":false,"reasoning":false,"temperature":true,"tool_call":true,"limit":{"context":10000,"output":2048},"cost":{"input":1,"output":2,"cache_read":0.1,"cache_write":1.25}}}}}"#,
            )
            .unwrap(),
        )
        .unwrap());
        catalog.configure(&[parse_json(
            r#"{"model":{"providerID":"anthropic","model":"judge"},"providers":{"anthropic":{"package":"@ycoding-ai/ai/providers/anthropic","settings":{"apiKey":"synthetic"}}}}"#,
        ).unwrap()]).unwrap();
        let selection = ycoding_schema::model::Ref {
            provider_id: ycoding_schema::provider::Id("anthropic".into()),
            id: "judge".into(),
            variant: None,
            profile: None,
        };
        let info = model::Resolver::new(catalog)
            .resolve(&selection, &[], None)
            .unwrap()
            .info;
        let resolved = Resolved {
            model: model::from_catalog_model(&info, None).unwrap(),
            selection,
            info,
            account_identity: None,
        };
        let clock: Arc<dyn crate::session::runner::Clock> =
            Arc::new(crate::session::runner::WallClock);
        let generation = crate::generation_activity::Service::new(clock.now(), clock.nanos());
        Self {
            generation,
            clock,
            session: service
                .get(&session::Id::new("ses_one").unwrap())
                .unwrap()
                .unwrap(),
            store,
            service,
            resolved,
            agent: agent::empty("decision".into()),
            consumed: Arc::new(WaitQueue::new()),
            stopped: Arc::new(AtomicUsize::new(0)),
        }
    }

    async fn run(&self, cancellation: &Cancellation, usage: bool) -> Result<Streamed, String> {
        let events = if usage {
            VecDeque::from([llm::Event::StepFinish {
                index: 0.0,
                finish: llm::Finish {
                    reason: llm::FinishReason::Stop,
                    usage: Some(llm::Usage {
                        input_tokens: Some(16.0),
                        non_cached_input_tokens: Some(11.0),
                        output_tokens: Some(7.0),
                        cache_read_input_tokens: Some(3.0),
                        cache_write_input_tokens: Some(2.0),
                        ..Default::default()
                    }),
                    provider_metadata: None,
                },
            }])
        } else {
            VecDeque::new()
        };
        self.run_events(cancellation, events).await
    }

    async fn run_events(
        &self,
        cancellation: &Cancellation,
        events: VecDeque<llm::Event>,
    ) -> Result<Streamed, String> {
        let begin = provider_request::Begin {
            session: self.session.id.clone(),
            model: self.resolved.selection.clone(),
            route_id: self.resolved.model.route.id.clone(),
            connection_identity_digest: None,
            prompt_cache_key: "a".repeat(64),
            system_digest: "b".repeat(64),
            tool_digest: "c".repeat(64),
        };
        let pending = self
            .service
            .begin_provider_request_attributed(&begin, Attribution::Unanchored)
            .await
            .unwrap();
        consume(
            &self.service,
            &StreamInput {
                generation: &self.generation,
                clock: &self.clock,
                session: &self.session,
                resolved: &self.resolved,
                agent: &self.agent,
                source: "decision",
                input_id: None,
                request: llm::Request::new(self.resolved.model.clone()),
                cancellation,
                byte_limit: Some(1024),
                require_stop: true,
                attribution: Attribution::Unanchored,
            },
            begin,
            pending,
            std::future::ready(Ok(Script {
                events,
                consumed: self.consumed.clone(),
                stopped: self.stopped.clone(),
            })),
        )
        .await
    }

    async fn assert_settled(&self, usage: bool) {
        self.store.submit(|_| Ok(())).unwrap().await.unwrap();
        let snapshot = self.store.snapshot().unwrap();
        let requests = resources::requests(
            &snapshot,
            self.session.id.as_lossless(),
            IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap();
        assert_eq!(requests.len(), 1, "one helper attempt must settle durably");
        let record = &requests[0].record;
        assert_eq!(record.attempts, 1);
        assert_eq!(record.source.as_str(), Some("decision"));
        let tokens = parse_json(if usage {
            TOKENS
        } else {
            r#"{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#
        })
        .unwrap();
        assert_eq!(record.tokens.value(), &tokens);
        if usage {
            assert!((record.cost.unwrap() - 0.0000278).abs() < 1e-12);
        } else {
            assert!(record.cost.is_none());
        }
        let events = snapshot
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
            .unwrap();
        for (kind, expected) in [
            ("session.usage.recorded.1", usize::from(usage)),
            ("session.provider.request.recorded.2", 1),
        ] {
            let matching = events
                .iter()
                .filter(|event| event.type_.as_str() == Some(kind))
                .collect::<Vec<_>>();
            assert_eq!(matching.len(), expected, "{kind} must settle exactly once");
            for event in matching {
                let JsonValue::Object(data) = &event.data else {
                    panic!("event data must be an object")
                };
                assert_eq!(data.get(&"tokens".into()), Some(&tokens));
            }
        }
        assert_eq!(self.stopped.load(Ordering::SeqCst), 1);
        assert!(
            usage_activity::snapshot(&self.service.client)
                .requests
                .is_empty()
        );
    }

    fn assert_unsettled(&self) {
        let snapshot = self.store.snapshot().unwrap();
        assert!(
            resources::requests(
                &snapshot,
                self.session.id.as_lossless(),
                IndexOrder::Ascending,
                None,
                10,
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            snapshot
                .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
                .unwrap()
                .iter()
                .all(|event| !matches!(
                    event.type_.as_str(),
                    Some("session.usage.recorded.1" | "session.provider.request.recorded.2")
                ))
        );
        assert_eq!(self.stopped.load(Ordering::SeqCst), 1);
        assert!(
            usage_activity::snapshot(&self.service.client)
                .requests
                .is_empty()
        );
    }
}

#[compio::test]
async fn helper_cache_coverage_requires_every_report_and_keeps_each_known_amount_on_cancellation() {
    let usage = |read, write| llm::Usage {
        non_cached_input_tokens: Some(11.),
        output_tokens: Some(7.),
        cache_read_input_tokens: read,
        cache_write_input_tokens: write,
        ..Default::default()
    };
    for (other, read, write, reported) in [
        (None, 0, 0, 0),
        (Some(usage(None, Some(0.))), 0, 1, 1),
        (Some(usage(Some(0.), None)), 1, 0, 1),
        (Some(usage(Some(0.), Some(0.))), 1, 1, 1),
    ] {
        for first in [true, false] {
            let world = World::new();
            let cancellation = Cancellation::default();
            let mut reports = [Some(usage(Some(3.), Some(2.))), other.clone()];
            if first {
                reports.reverse();
            }
            let events = reports
                .into_iter()
                .enumerate()
                .map(|(i, usage)| llm::Event::StepFinish {
                    index: i as f64,
                    finish: llm::Finish {
                        reason: llm::FinishReason::Stop,
                        usage,
                        provider_metadata: None,
                    },
                })
                .collect();
            let mut call = Box::pin(world.run_events(&cancellation, events).fuse());
            crate::exec::timeout(BOUND, async {
                futures_util::select! {
                    _ = world.consumed.wait().fuse() => {},
                    _ = call => panic!("provider must remain open"),
                }
            })
            .await
            .unwrap();
            cancellation.cancel();
            assert!(
                crate::exec::timeout(BOUND, call)
                    .await
                    .unwrap()
                    .unwrap()
                    .cancelled
            );
            let snapshot = world.store.snapshot().unwrap();
            let rows = resources::requests(
                &snapshot,
                world.session.id.as_lossless(),
                IndexOrder::Ascending,
                None,
                10,
            )
            .unwrap();
            assert_eq!(rows.len(), 1);
            let row = &rows[0].record;
            assert_eq!(row.cache_read_reported, Some(read));
            assert_eq!(row.cache_write_reported, Some(write));
            assert_eq!(row.usage_reported, Some(reported));
            let tokens = row.tokens.domain().unwrap();
            assert_eq!(tokens.cache.read.get(), 3.);
            assert_eq!(tokens.cache.write.get(), 2.);
            assert_eq!(tokens.input.get(), if reported == 1 { 22. } else { 11. });
            if reported != 1 {
                assert!(row.cost.is_none());
            }
            assert_eq!(world.stopped.load(Ordering::SeqCst), 1);
        }
    }
}

#[compio::test]
async fn helper_deadline_drop_preserves_consumed_usage_and_stops_stream() {
    let world = World::new();
    let cancellation = Cancellation::default();
    let mut call = Box::pin(world.run(&cancellation, true).fuse());
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    assert!(
        crate::exec::timeout(Duration::from_millis(10), call)
            .await
            .is_err()
    );
    assert!(!cancellation.is_cancelled());
    world.assert_settled(true).await;
}

#[compio::test]
async fn standalone_helpers_preserve_the_selected_profile_and_refuse_mismatch_or_closed_state() {
    use crate::resources::{config, credential};
    use crate::session::standalone;
    use ycoding_schema::{DomainDecode, DomainEncode};

    let world = World::new();
    let root = std::env::temp_dir().join(format!(
        "ycoding-helper-binding-{}",
        provider_request::new_id()
            .unwrap()
            .as_lossless()
            .to_utf8()
            .unwrap()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let roots = config::Roots::development(&root).unwrap();
    let snapshot = config::standalone::Snapshot::read(&roots).unwrap();
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/model-catalog/models-dev-reasoning.json"
            )))
            .unwrap(),
        )
        .unwrap(),
    );
    catalog
        .configure(&[parse_json(
            r#"{"providers":{"openai":{"package":"@ycoding-ai/ai/providers/openai"}}}"#,
        )
        .unwrap()])
        .unwrap();
    let models = Arc::new(model::Resolver::new(catalog));
    let credentials = credential::Service::new(world.store.client());
    for (id, profile, secret) in [
        ("helper-work", "Work", "synthetic-work-key"),
        ("helper-other", "Other", "synthetic-other-key"),
    ] {
        credentials
            .create(
                id.into(),
                "openai".into(),
                Some(profile.into()),
                resources::Secret::new(
                    ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
                        key: secret.into(),
                        metadata: None,
                    })
                    .encode(),
                )
                .unwrap(),
                1,
            )
            .await
            .unwrap();
    }
    let selected = ycoding_schema::model::Ref::decode(
        &parse_json(
            r#"{"providerID":"openai","id":"gpt-reasoning","variant":"high","profile":"Work"}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let binding = credentials
        .bind("openai".into(), "openai".into(), "Work".into())
        .unwrap()
        .domain()
        .unwrap();
    let saved_selection = selected.clone();
    let saved_binding = binding.clone();
    world
        .store
        .submit(move |tx| {
            let mut row = test_support::record("ses_one");
            row.scope = "standalone".into();
            row.model = Some(ycoding_store::session::Document::from_domain(
                &saved_selection,
            )?);
            row.profile_binding = Some(ycoding_store::session::Document::from_domain(
                &saved_binding,
            )?);
            ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let session = world.service.get(&world.session.id).unwrap().unwrap();
    let state = Arc::new(standalone::State::new(
        snapshot,
        session.location.clone(),
        world.service.clone(),
        models.clone(),
        credentials.clone(),
    ));
    assert_eq!(
        credentials.active(&"openai".into()).unwrap().unwrap().id(),
        &"helper-other".into()
    );
    let expected =
        model::account_identity(&credentials.get(&"helper-work".into()).unwrap().unwrap())
            .to_utf8()
            .unwrap();
    let helpers = super::Models {
        standalone: Some(state.clone()),
        models,
        credentials,
        auth: Default::default(),
        claude: None,
        store: world.service.clone(),
        settings: Default::default(),
    };
    assert_eq!(
        helpers.identity(Some(&session), &selected).unwrap(),
        Some(expected.clone())
    );
    let resolved = helpers
        .resolve_optional(Some(&session), &selected)
        .await
        .unwrap();
    assert_eq!(resolved.selection, selected);
    assert_eq!(resolved.info.id, selected.id);
    assert_eq!(resolved.account_identity, Some(expected));
    let mut mismatched = selected.clone();
    mismatched.profile = Some(ycoding_schema::model::ProfileName("Other".into()));
    assert!(
        helpers
            .identity(Some(&session), &mismatched)
            .unwrap_err()
            .contains("saved binding")
    );
    assert!(
        helpers
            .resolve_optional(Some(&session), &mismatched)
            .await
            .err()
            .unwrap()
            .contains("saved binding")
    );
    let mut missing = selected.clone();
    missing.profile = None;
    assert!(
        helpers
            .identity(Some(&session), &missing)
            .unwrap_err()
            .contains("explicit profile")
    );
    assert!(
        helpers
            .resolve_optional(None, &selected)
            .await
            .err()
            .unwrap()
            .contains("requires a Session")
    );
    state.close();
    assert!(
        helpers
            .identity(Some(&session), &selected)
            .unwrap_err()
            .contains("closed")
    );
    assert!(
        helpers
            .resolve_optional(Some(&session), &selected)
            .await
            .err()
            .unwrap()
            .contains("closed")
    );
}

#[compio::test]
async fn provider_http_traces_exclude_credentials_urls_and_payloads() {
    use compio::buf::BufResult;
    use compio::io::{AsyncRead, AsyncWriteExt};
    use compio::net::TcpListener;
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::{Layer, layer::SubscriberExt};
    use ycoding_ai::{
        auth::{Credential, ProviderAuth},
        route::{Executor, Route},
    };

    let logs = Logs::default();
    let writer = logs.clone();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .without_time()
                .with_ansi(false)
                .with_target(false)
                .with_level(false)
                .with_writer(move || writer.clone())
                .with_filter(tracing_subscriber::filter::filter_fn(|metadata| {
                    metadata.target() == "ycoding_ai::route"
                        && metadata.level() <= &tracing::Level::DEBUG
                })),
        ),
    );
    async {
        for mode in ["response", "connection", "stream"] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let route = Route::anthropic_compatible(format!("http://{address}/v1/"), None,
                ProviderAuth::ApiKey(Credential::value("trace-credential-marker"))).unwrap();
            let mut request = llm::Request::new(route.model("claude-sonnet-4-5"));
            request.messages.push(llm::Message::user("trace-payload-marker"));
            let executor = Executor::new(Executor::http_client().unwrap());
            if mode == "connection" {
                drop(listener);
                let mut prepared = route.prepare(&request).unwrap();
                prepared.url.set_query(Some("token=trace-query-marker"));
                assert!(executor.execute(&prepared).await.is_err());
                continue;
            }
            let server = crate::exec::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                loop {
                    let BufResult(count, chunk) = socket.read(vec![0u8; 1024]).await;
                    let count = count.unwrap();
                    assert_ne!(count, 0);
                    bytes.extend_from_slice(&chunk[..count]);
                    if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]);
                        let length: usize = headers.lines().find_map(|line| line.to_ascii_lowercase()
                            .strip_prefix("content-length: ").map(str::to_owned))
                            .unwrap().parse().unwrap();
                        if bytes.len() >= end + 4 + length { break; }
                    }
                }
                let received = String::from_utf8(bytes).unwrap();
                assert!(received.contains("trace-credential-marker"));
                assert!(received.contains("trace-payload-marker"));
                if mode == "stream" {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 500\r\nConnection: close\r\n\r\n".to_vec()).await.0.unwrap();
                } else {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec()).await.0.unwrap();
                }
            });
            if mode == "stream" {
                let mut stream = executor.stream(&request).await.unwrap();
                let mut failed = false;
                while let Some(event) = stream.next().await.transpose() {
                    if event.is_err() { failed = true; break; }
                }
                assert!(failed);
            } else {
                let mut prepared = route.prepare(&request).unwrap();
                prepared.url.set_query(Some("token=trace-query-marker"));
                assert_eq!(executor.execute(&prepared).await.unwrap().status(), 200);
            }
            server.await.unwrap();
        }
    }.with_subscriber(dispatch).await;
    let bytes = logs.0.lock().unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    for message in [
        "provider HTTP response",
        "provider HTTP failure",
        "provider stream failure",
    ] {
        assert!(text.contains(message), "missing {message}: {text}");
    }
    assert!(text.contains("method=\"POST\""));
    assert!(text.contains("status=200"));
    assert!(text.contains("kind=\"ECONNREFUSED\""), "{text}");
    for marker in [
        "trace-credential-marker",
        "trace-query-marker",
        "trace-payload-marker",
        "http://",
        "127.0.0.1",
    ] {
        assert!(!text.contains(marker), "unexpected {marker}: {text}");
    }
}

#[compio::test]
async fn helper_outer_cancellation_preserves_consumed_usage_and_stops_stream() {
    let world = World::new();
    let cancellation = Cancellation::default();
    let mut call = Box::pin(
        async {
            futures_util::select_biased! {
                _ = cancellation.cancelled().fuse() => None,
                result = world.run(&cancellation, true).fuse() => Some(result),
            }
        }
        .fuse(),
    );
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    cancellation.cancel();
    assert!(call.await.is_none());
    world.assert_settled(true).await;
}

#[compio::test]
async fn helper_cooperative_cancellation_preserves_only_reported_usage() {
    for usage in [true, false] {
        let world = World::new();
        let cancellation = Cancellation::default();
        let mut call = Box::pin(world.run(&cancellation, usage).fuse());
        crate::exec::timeout(BOUND, async {
            futures_util::select! {
                _ = world.consumed.wait().fuse() => {},
                _ = call => panic!("provider must remain open"),
            }
        })
        .await
        .unwrap();
        cancellation.cancel();
        let result = crate::exec::timeout(BOUND, call).await.unwrap().unwrap();
        assert!(result.cancelled);
        assert_eq!(result.tokens.is_some(), usage);
        world.assert_settled(usage).await;
    }
}

#[compio::test]
async fn helper_drop_during_queued_settlement_keeps_both_ledger_events() {
    let world = World::new();
    let active_at_commit = Arc::new(AtomicUsize::new(0));
    let observed = active_at_commit.clone();
    let client = world.store.client();
    let _observation = world.store.observe_projections(move |_, _, events, _| {
        if !events
            .iter()
            .any(|event| event.type_.as_str() == Some("session.provider.request.recorded.2"))
        {
            return true;
        }
        observed.store(
            usage_activity::snapshot(&client).requests.len(),
            Ordering::SeqCst,
        );
        false
    });
    let cancellation = Cancellation::default();
    let mut call = Box::pin(world.run(&cancellation, true).fuse());
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    let (started, reached) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let gate = world
        .store
        .submit(move |_| {
            started.send(()).unwrap();
            blocked.recv_timeout(BOUND).unwrap();
            Ok(())
        })
        .unwrap();
    reached.recv_timeout(BOUND).unwrap();
    cancellation.cancel();
    let settlement_pending =
        poll_fn(|context| Poll::Ready(call.as_mut().poll(context).is_pending())).await;
    drop(call);
    let active_while_queued = usage_activity::snapshot(&world.service.client)
        .requests
        .len();
    release.send(()).unwrap();
    gate.await.unwrap();
    assert!(
        settlement_pending,
        "the blocked writer must hold settlement"
    );
    assert_eq!(active_while_queued, 1);
    world.assert_settled(true).await;
    assert_eq!(active_at_commit.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn helper_drop_reports_queue_rejection_without_payload_or_error_text() {
    let world = World::new();
    let cancellation = Cancellation::default();
    let mut call = Box::pin(world.run(&cancellation, true).fuse());
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    let (started, reached) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let gate = world
        .store
        .submit(move |_| {
            started.send(()).unwrap();
            blocked.recv_timeout(BOUND).unwrap();
            Ok(())
        })
        .unwrap();
    reached.recv_timeout(BOUND).unwrap();
    let queued = (0..ycoding_store::Options::core().queue_capacity)
        .map(|_| world.store.submit(|_| Ok(())).unwrap())
        .collect::<Vec<_>>();
    let logs = Logs::default();
    tracing::dispatcher::with_default(&logs.dispatch(), || drop(call));
    release.send(()).unwrap();
    gate.await.unwrap();
    for receipt in queued {
        receipt.await.unwrap();
    }
    logs.assert_failure("Helper settlement admission failed", "queue_full");
    assert!(!cancellation.is_cancelled());
    world.assert_unsettled();
}

#[compio::test]
async fn helper_drop_reports_projection_failure_and_rolls_back_ledger_events() {
    let world = World::new();
    let cancellation = Cancellation::default();
    let mut call = Box::pin(world.run(&cancellation, true).fuse());
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    world
        .store
        .submit(|tx| {
            let mut session = test_support::record("ses_one");
            session.tokens_input = i64::MAX;
            ycoding_store::session::SessionTable::put(tx, &session)
        })
        .unwrap()
        .await
        .unwrap();
    let logs = Logs::default();
    tracing::dispatcher::with_default(&logs.dispatch(), || drop(call));
    world.store.submit(|_| Ok(())).unwrap().await.unwrap();
    logs.assert_failure("Helper settlement failed", "transaction_rejected");
    assert!(!world.store.is_fenced());
    let session = world
        .store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::session::SessionTable>(&crate::session::key(
            world.session.id.as_lossless(),
        ))
        .unwrap()
        .unwrap();
    assert_eq!(session.cost, 0.0);
    assert_eq!(session.tokens_input, i64::MAX);
    assert_eq!(session.tokens_output, 0);
    world.assert_unsettled();
}

#[compio::test]
async fn helper_drop_reports_fenced_accepted_work_without_a_receipt() {
    let mut world = World::new();
    let catalog = world.store.catalog();
    let project = world
        .store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::project::ProjectTable>(&crate::session::key(
            world.session.project_id.as_lossless(),
        ))
        .unwrap()
        .unwrap();
    let path = std::env::temp_dir().join(format!(
        "ycoding-helper-fenced-{}.redb",
        provider_request::new_id()
            .unwrap()
            .as_lossless()
            .to_utf8()
            .unwrap()
    ));
    let store = Store::initialize(
        &path,
        ycoding_store::Options::core(),
        catalog,
        world.store.metadata().clone(),
    )
    .unwrap();
    store
        .submit(move |tx| {
            ycoding_store::project::ProjectTable::insert(tx, &project)?;
            ycoding_store::session::SessionTable::insert(tx, &test_support::record("ses_one"))
        })
        .unwrap()
        .await
        .unwrap();
    world.service = Service::new(store.client());
    world.store = store;
    let cancellation = Cancellation::default();
    let mut call = Box::pin(world.run(&cancellation, true).fuse());
    crate::exec::timeout(BOUND, async {
        futures_util::select! {
            _ = world.consumed.wait().fuse() => {},
            _ = call => panic!("provider must remain open after usage"),
        }
    })
    .await
    .unwrap();
    let (started, reached) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let gate = world
        .store
        .submit(move |_| -> Result<(), ycoding_store::Error> {
            started.send(()).unwrap();
            blocked.recv_timeout(BOUND).unwrap();
            panic!("synthetic writer panic");
        })
        .unwrap();
    reached.recv_timeout(BOUND).unwrap();
    let logs = Logs::default();
    tracing::dispatcher::with_default(&logs.dispatch(), || drop(call));
    let (settled, observed) = mpsc::channel();
    let barrier = world
        .store
        .submit_owned(
            |_| Ok(()),
            move |result| {
                settled
                    .send(matches!(result, Err(ycoding_store::Error::WriterFenced)))
                    .unwrap();
            },
        )
        .unwrap();
    release.send(()).unwrap();
    assert!(matches!(
        gate.await,
        Err(ycoding_store::Error::WriterPanicked)
    ));
    assert!(matches!(
        barrier.await,
        Err(ycoding_store::Error::WriterFenced)
    ));
    assert!(observed.recv_timeout(BOUND).unwrap());
    logs.assert_failure("Helper settlement failed", "writer_fenced");
    assert!(world.store.is_fenced());
    assert!(matches!(
        world.store.snapshot(),
        Err(ycoding_store::Error::WriterFenced)
    ));
    assert_eq!(world.stopped.load(Ordering::SeqCst), 1);
    assert!(
        usage_activity::snapshot(&world.service.client)
            .requests
            .is_empty()
    );
    world.store.shutdown().unwrap();
    let store = Store::open(&path, ycoding_store::Options::core(), catalog).unwrap();
    let world = World {
        service: Service::new(store.client()),
        store,
        ..world
    };
    world.assert_unsettled();
    drop(world);
    std::fs::remove_file(path).unwrap();
}
