include!("policy_fixture.rs");
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use ycoding_core::{
    dots::{
        Admission, DecisionServices, Decisions,
        access::{Access, ConfigurationStatus, Error},
        native::{
            Backend, Channel, ChannelAddress, Configuration, Host, Listener, Model, NativeFuture,
            Options, Pins, RemovalLease, ResolvedCredential, Skill, Subscription,
        },
    },
    process::guardrails::{Guardrails, Limits, Settings},
    resources::{config, credential},
    session::{orchestration, pending, review, run_coordinator, store::Service},
    tools::policy::{forms::Forms, permissions::Permissions, questions::Questions},
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, form, guardrail, location, model,
    parse_json, permission, session, session_pending,
};

type AsyncGate = (
    futures_channel::oneshot::Sender<()>,
    futures_channel::oneshot::Receiver<()>,
);
type BlockingGate = (
    futures_channel::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

async fn synthetic_rest_response(
    client: cyper::Client,
    status: u16,
    body: &str,
) -> Result<cyper::Response, cyper::Error> {
    use compio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
    let body = body.to_owned();
    let address = compio::runtime::spawn(async move {
        let listener = compio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind synthetic rest listener");
        let address = listener.local_addr().expect("synthetic rest address");
        compio::runtime::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.read(Vec::with_capacity(4096)).await;
                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.into_bytes()).await;
                let _ = stream.shutdown().await;
            }
        })
        .detach();
        address
    })
    .await
    .expect("synthetic rest listener task");
    client.get(format!("http://{address}/"))?.send().await
}

struct Execution {
    client: ycoding_store::Client,
    recoveries: Arc<AtomicUsize>,
    recovery_gate: Arc<std::sync::Mutex<Option<AsyncGate>>>,
}
impl orchestration::Execution for Execution {
    fn wake(&self, _: &session::Id) -> run_coordinator::Outcome {
        Ok(())
    }
    fn resume(&self, _: &session::Id) -> run_coordinator::RunFuture {
        Box::pin(async { Ok(()) })
    }
    fn interrupt(&self, _: &session::Id) -> run_coordinator::RunFuture {
        Box::pin(async { Ok(()) })
    }
}
impl review::Delivery for Execution {
    fn wake(&self, _: &session::Id) {}
    fn answer_child<'a>(&'a self, _: review::ChildAnswer) -> review::DeliveryFuture<'a> {
        Box::pin(async {
            Err(review::DeliveryError::Conflict(
                "outside selected fixture".into(),
            ))
        })
    }
    fn resolve_recovery<'a>(
        &'a self,
        resolution: review::RecoveryResolution,
    ) -> review::DeliveryFuture<'a> {
        Box::pin(async move {
            let gate = self.recovery_gate.lock().unwrap().take();
            if let Some((entered, release)) = gate {
                entered.send(()).unwrap();
                release.await.unwrap();
            }
            let claim = resolution.claim;
            self.client
                .submit(move |tx| claim.commit(tx, 8))
                .map_err(review::DeliveryError::Store)?
                .await
                .map_err(review::DeliveryError::Store)?;
            self.recoveries.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }
}
struct NativeBackend {
    sessions: Service,
    decisions: Arc<Decisions>,
    calls: AtomicUsize,
    interrupted: AtomicUsize,
    active: Arc<AtomicBool>,
    listeners: Arc<std::sync::Mutex<BTreeMap<usize, Listener>>>,
    next_listener: AtomicUsize,
    stopped_subscriptions: Arc<AtomicUsize>,
    failing_selections: std::sync::Mutex<std::collections::BTreeSet<String>>,
    archiving_selections: std::sync::Mutex<std::collections::BTreeSet<String>>,
    client: ycoding_store::Client,
    pause_catalog: std::sync::Mutex<Option<AsyncGate>>,
}
impl NativeBackend {
    fn active_subscriptions(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
    fn stopped_subscriptions(&self) -> usize {
        self.stopped_subscriptions.load(Ordering::Acquire)
    }
}
struct NativeRemoval {
    members: Vec<session::Id>,
    active: Arc<AtomicBool>,
}
impl RemovalLease for NativeRemoval {
    fn members(&self) -> &[session::Id] {
        &self.members
    }
    fn is_current(&self) -> bool {
        !self.active.load(Ordering::Acquire)
    }
}
impl Backend for NativeBackend {
    fn decisions(&self, _: session::Info) -> NativeFuture<'_, Arc<Decisions>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let service = self.decisions.clone();
        Box::pin(async move { Ok(service) })
    }
    fn selected_model(&self, session: session::Info) -> NativeFuture<'_, Option<model::Ref>> {
        let id = session.id.as_lossless().to_utf8().unwrap_or_default();
        let archiving = self.archiving_selections.lock().unwrap().contains(&id);
        let failing = self.failing_selections.lock().unwrap().contains(&id);
        let client = self.client.clone();
        Box::pin(async move {
            if archiving {
                let root = id.clone();
                if let Ok(receipt) = client.submit(move |tx| {
                    let root = LosslessString::from(root.as_str());
                    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&root)]);
                    let mut row = tx
                        .get::<ycoding_store::session::SessionTable>(&key)?
                        .unwrap();
                    row.time_archived = Some(9);
                    tx.put::<ycoding_store::session::SessionTable>(&row)
                }) {
                    let _ = receipt.await;
                }
            }
            if failing {
                return Err(Error::Unavailable);
            }
            Ok(None)
        })
    }
    fn models(&self, location: location::Ref) -> NativeFuture<'_, Vec<Model>> {
        let pause = self.pause_catalog.lock().unwrap().take();
        Box::pin(async move {
            if let Some((started, released)) = pause {
                started.send(()).unwrap();
                released.await.unwrap();
            }
            Ok(vec![Model {
                id: location.directory.as_lossless().to_utf8().unwrap(),
                provider_id: "fixture".into(),
                name: None,
                profile: None,
                active: None,
                variants: None,
                is_default: None,
            }])
        })
    }
    fn validate_model(&self, _: location::Ref, _: model::Ref) -> NativeFuture<'_, model::Ref> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn switch_model(&self, _: session::Info, _: model::Ref, _: Admission) -> NativeFuture<'_, ()> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn retire_root(
        &self,
        root: session::Id,
        admission: Admission,
    ) -> NativeFuture<'_, Box<dyn RemovalLease>> {
        Box::pin(async move {
            admission
                .validate(&self.sessions, Some(&root))
                .await
                .map_err(|_| Error::Unavailable)?;
            if self.active.load(Ordering::Acquire) {
                return Err(Error::Unavailable);
            }
            let snapshot = self.client.snapshot().map_err(|_| Error::Unavailable)?;
            let mut reader = ycoding_core::session::family::Reader::Snapshot(&snapshot);
            let members = ycoding_core::session::family::members(&mut reader, root.as_lossless())
                .map_err(|_| Error::Unavailable)?
                .into_iter()
                .map(session::Id::new)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::Unavailable)?;
            Ok(Box::new(NativeRemoval {
                members,
                active: self.active.clone(),
            }) as Box<dyn RemovalLease>)
        })
    }
    fn skills(&self, _: session::Info) -> NativeFuture<'_, Vec<Skill>> {
        Box::pin(async {
            Ok(vec![Skill {
                id: "fixture-skill".into(),
                name: None,
            }])
        })
    }
    fn active(&self, _: &session::Id) -> bool {
        self.active.load(Ordering::Acquire)
    }
    fn prompt(&self, request: pending::Request, admission: Admission) -> NativeFuture<'_, ()> {
        Box::pin(async move {
            admission
                .admit_input(&self.sessions, request)
                .await
                .map(|_| ())
                .map_err(|_| Error::Unavailable)
        })
    }
    fn interrupt(&self, _: session::Id) -> NativeFuture<'_, ()> {
        self.interrupted.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(()) })
    }
    fn subscribe(
        &self,
        listener: Listener,
        _: ycoding_core::dots::native::Retirement,
    ) -> Result<Subscription, Error> {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        self.listeners.lock().unwrap().insert(id, listener);
        let listeners = self.listeners.clone();
        let stopped = self.stopped_subscriptions.clone();
        Ok(Subscription::new(move || {
            if listeners.lock().unwrap().remove(&id).is_some() {
                stopped.fetch_add(1, Ordering::AcqRel);
            }
        }))
    }
}
struct NativeFixture {
    fixture: Fixture,
    host: Host,
    access: Access,
    backend: Arc<NativeBackend>,
    questions: Questions,
    forms: Forms,
    permissions: Permissions,
    reviews: review::Service,
    orchestration: orchestration::Service,
    guardrails: Guardrails,
    custom_decision: Arc<std::sync::Mutex<guardrail::RuleDecision>>,
    recoveries: Arc<AtomicUsize>,
    recovery_gate: Arc<std::sync::Mutex<Option<AsyncGate>>>,
    live: Arc<AtomicBool>,
    checks: Arc<AtomicUsize>,
    checked: Arc<std::sync::Mutex<Option<BlockingGate>>>,
    root: session::Id,
    directory: PathBuf,
    profile_file: PathBuf,
}
impl NativeFixture {
    async fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "ycoding-native-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let roots = config::Roots::runtime(
            &directory,
            &directory.join("tmp"),
            &BTreeMap::from([(
                "YCODING_CONFIG_DIR".into(),
                directory.join("global").to_str().unwrap().into(),
            )]),
        )
        .unwrap();
        std::fs::create_dir_all(&roots.config).unwrap();
        let profile_file = roots.config.join("ycoding.json");
        std::fs::write(
            &profile_file,
            r#"{"dots":{"enabled":true,"profile":"selected"}}"#,
        )
        .unwrap();
        let global = Arc::new(
            config::Configuration::load(config::LoadOptions {
                directory: directory.clone(),
                roots,
                project: false,
                file: None,
                content: None,
                env: BTreeMap::new(),
            })
            .unwrap(),
        );
        let fixture = Fixture::default();
        let root = fixture.session("ses_native_root", None, 0, false, None);
        let credentials = credential::Service::new(fixture.store.client());
        credentials.create("credential_selected".into(), "openai".into(), Some("selected".into()), ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap(), 1).await.unwrap();
        let access = Access::new(
            fixture.store.client(),
            Arc::new(|| {
                Ok(ConfigurationStatus {
                    ready: true,
                    profile: Some("selected".into()),
                    consent_binding: None,
                    message: None,
                })
            }),
        );
        access.set(true, 0).await.unwrap();
        let sessions = Service::new(fixture.store.client());
        let forms = Forms::new(fixture.authority(), fixture.publisher());
        let permissions = fixture.permissions();
        let custom_decision = Arc::new(std::sync::Mutex::new(guardrail::RuleDecision::Ask));
        let selected = custom_decision.clone();
        let guardrails = Guardrails::new(
            fixture.authority(),
            Settings {
                workdir: "/workspace/project".into(),
                custom: Arc::new(move || {
                    vec![ycoding_core::process::guardrails::CustomLayer {
                        rules: vec![
                            guardrail::Rule {
                                id: "synthetic_policy".into(),
                                source: guardrail::RuleSource::Custom,
                                decision: *selected.lock().unwrap(),
                                actions: vec!["file_mutation".into()],
                                resources: vec!["*".into()],
                                reason: "Synthetic review".into(),
                                priority: ycoding_schema::schema::Int::new(0).unwrap(),
                            },
                            guardrail::Rule {
                                id: "destructive_rm".into(),
                                source: guardrail::RuleSource::Custom,
                                decision: guardrail::RuleDecision::Ask,
                                actions: vec!["shell".into()],
                                resources: vec!["rm -rf*".into()],
                                reason: "Destructive rm".into(),
                                priority: ycoding_schema::schema::Int::new(0).unwrap(),
                            },
                        ],
                        invalid_files: vec![],
                    }]
                }),
                enabled: true,
                limits: Limits::default(),
            },
            fixture.publisher(),
        );
        let recoveries = Arc::new(AtomicUsize::new(0));
        let recovery_gate = Arc::new(std::sync::Mutex::new(None));
        let execution = Arc::new(Execution {
            client: fixture.store.client(),
            recoveries: recoveries.clone(),
            recovery_gate: recovery_gate.clone(),
        });
        let reviews = review::Service::new(sessions.clone(), execution.clone());
        let orchestration = orchestration::Service::new(sessions.clone(), execution);
        let live = Arc::new(AtomicBool::new(true));
        let checks = Arc::new(AtomicUsize::new(0));
        let checked = Arc::new(std::sync::Mutex::new(None::<BlockingGate>));
        let current = live.clone();
        let counted = checks.clone();
        let notified = checked.clone();
        let questions = Questions::for_location(
            fixture.authority(),
            fixture.publisher(),
            permissions.clone(),
            location::Ref::decode(&parse_json(r#"{"directory":"/workspace/project"}"#).unwrap())
                .unwrap(),
        );
        let decisions = Arc::new(Decisions::new(DecisionServices {
            forms: forms.clone(),
            permissions: permissions.clone(),
            questions: questions.clone(),
            guardrails: guardrails.clone(),
            reviews: reviews.clone(),
            orchestration: orchestration.clone(),
            lease: Arc::new(()),
            is_current: Arc::new(move || {
                let current = current.load(Ordering::Acquire);
                if counted.fetch_add(1, Ordering::AcqRel) == 1
                    && let Some((notify, released)) = notified.lock().unwrap().take()
                {
                    let _ = notify.send(());
                    released.recv().unwrap();
                }
                current
            }),
        }));
        let backend = Arc::new(NativeBackend {
            sessions: sessions.clone(),
            decisions,
            calls: AtomicUsize::new(0),
            interrupted: AtomicUsize::new(0),
            active: Arc::new(AtomicBool::new(false)),
            listeners: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            next_listener: AtomicUsize::new(0),
            stopped_subscriptions: Arc::new(AtomicUsize::new(0)),
            failing_selections: std::sync::Mutex::new(Default::default()),
            archiving_selections: std::sync::Mutex::new(Default::default()),
            client: fixture.store.client(),
            pause_catalog: std::sync::Mutex::new(None),
        });
        let host = Host::new(Options {
            access: access.clone(),
            global,
            credentials,
            sessions,
            client: fixture.store.client(),
            backend: backend.clone(),
            credential: Arc::new(|profile, _| {
                Box::pin(async move {
                    Ok(Some(ResolvedCredential {
                        profile,
                        credential_id: "credential_selected".into(),
                        account_id: "synthetic-account".into(),
                        account_generation: 0,
                        access_token: "synthetic-access".into(),
                    }))
                })
            }),
        })
        .unwrap();
        Self {
            fixture,
            host,
            access,
            backend,
            forms,
            questions,
            permissions,
            reviews,
            orchestration,
            guardrails,
            custom_decision,
            recoveries,
            recovery_gate,
            live,
            checks,
            checked,
            root,
            directory,
            profile_file,
        }
    }
    fn receipts(&self) -> Vec<JsonValue> {
        self.fixture
            .store
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                100,
            )
            .unwrap()
            .into_iter()
            .filter(|event| event.type_.as_str() == Some("session.dots.decision.settled.1"))
            .map(|event| event.data)
            .collect()
    }
    fn event_count(&self, type_: &str, aggregate: &session::Id) -> usize {
        self.fixture
            .store
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                1000,
            )
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.type_.as_str() == Some(type_)
                    && &event.aggregate_id == aggregate.as_lossless()
            })
            .count()
    }
    fn emit(&self, aggregate: &str, type_: &str) {
        let item = ycoding_core::event_feed::Item {
            position: 1,
            payload: ycoding_core::event_feed::Payload::Durable(ycoding_store::session::Event {
                id: format!("evt_synthetic_{type_}_{aggregate}").into(),
                aggregate_id: aggregate.into(),
                seq: 1,
                created: 1,
                type_: type_.into(),
                data: parse_json("{}").unwrap(),
            }),
        };
        let listeners = self
            .backend
            .listeners
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for listener in listeners {
            listener(&item);
        }
    }
    fn pins(&self) -> Pins {
        let Configuration::Enabled {
            access_revision,
            profile,
            credential_id,
            account_id,
            account_generation,
        } = self.host.configuration().unwrap()
        else {
            panic!("fixture must enable native access");
        };
        Pins {
            access_revision,
            profile,
            credential_id,
            account_id,
            account_generation,
            environment_id: "environment_fixture".into(),
            connection_id: "connection_fixture".into(),
            is_current: Arc::new(|| true),
        }
    }
    fn channel(&self, stream: &str) -> Channel {
        self.host
            .attach(self.pins())
            .unwrap()
            .channel(ChannelAddress {
                client_id: "client_fixture".into(),
                stream_id: stream.into(),
            })
            .unwrap()
    }
    fn form(&self, id: &str) -> form::Info {
        let form = form::Info::decode(
            &ObjectEncoder::new()
                .field("id", id)
                .field("sessionID", &self.root)
                .field("title", "Synthetic choice")
                .field(
                    "fields",
                    &parse_json(r#"[{"type":"string","key":"value","required":true}]"#).unwrap(),
                )
                .finish(),
        )
        .unwrap();
        self.forms.create(form).unwrap()
    }
    async fn recovery(&self) {
        self.reviews.open(review::OpenInput { session_id: self.root.clone(), kind: ycoding_schema::session_review::Kind::Recovery, reason: ycoding_schema::session_review::Reason::decode(&JsonValue::String("restart".into())).unwrap(), choice: None, confidence: None, grades: None, origin: ycoding_schema::session_review::Origin::Request { request_id: "synthetic_recovery".into(), executor: false }, payload: ycoding_schema::session_review::Payload::decode(&parse_json(r#"{"type":"recovery","tools":[{"messageID":"msg_tool","callID":"call_synthetic","name":"edit"}]}"#).unwrap()).unwrap(), limit: 8, conversion: false, created: 4 }).await.unwrap();
    }
}
impl Drop for NativeFixture {
    fn drop(&mut self) {
        self.host.close();
    }
}

struct ConversationTransport;

impl ycoding_core::dots::access::Transport for ConversationTransport {
    fn status(&self) -> ycoding_core::dots::access::StatusFuture<'_> {
        Box::pin(async { Ok(ycoding_core::dots::access::TransportStatus::connecting()) })
    }
    fn computer(&self) -> ycoding_core::dots::access::ComputerFuture<'_> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn attach_computer(
        &self,
        _: ycoding_core::dots::access::ComputerAttach,
    ) -> ycoding_core::dots::access::ComputerFuture<'_> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn detach_computer(
        &self,
        _: ycoding_core::dots::access::ComputerDetach,
    ) -> ycoding_core::dots::access::ComputerFuture<'_> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn remove_computer(
        &self,
        _: ycoding_core::dots::access::ComputerRemove,
    ) -> ycoding_core::dots::access::ComputerFuture<'_> {
        Box::pin(async { Err(Error::Unavailable) })
    }
}

struct ConversationSocket {
    incoming: async_channel::Receiver<compio_ws::tungstenite::Message>,
    sender: async_channel::Sender<compio_ws::tungstenite::Message>,
    started: Arc<maitake_sync::WaitQueue>,
    received: Arc<maitake_sync::WaitQueue>,
    ping: Arc<maitake_sync::WaitQueue>,
    next_calls: Arc<AtomicUsize>,
    initialized: bool,
}

impl ycoding_core::dots::conversation::Socket for ConversationSocket {
    fn ready(
        &mut self,
    ) -> ycoding_core::dots::conversation::SocketFuture<
        '_,
        Result<(), ycoding_core::dots::conversation::SocketError>,
    > {
        Box::pin(async { Ok(()) })
    }
    fn start_send(
        &mut self,
        message: compio_ws::tungstenite::Message,
    ) -> Result<(), ycoding_core::dots::conversation::SocketError> {
        if matches!(message, compio_ws::tungstenite::Message::Ping(_)) {
            self.ping.wake();
            return Ok(());
        }
        if let Ok(text) = message.to_text()
            && let Ok(value) = parse_json(text)
        {
            let JsonValue::Object(fields) = value else {
                unreachable!()
            };
            if fields.get(&"method".into()) == Some(&JsonValue::String("initialize".into())) {
                self.sender
                    .try_send(compio_ws::tungstenite::Message::text(
                        ycoding_schema::stringify_json(
                            &ObjectEncoder::new()
                                .field("id", fields.get(&"id".into()).unwrap())
                                .field("result", &ObjectEncoder::new().finish())
                                .finish(),
                        ),
                    ))
                    .unwrap();
            } else if fields.get(&"method".into()) == Some(&JsonValue::String("initialized".into()))
            {
                self.initialized = true;
            }
        }
        Ok(())
    }
    fn flush(
        &mut self,
    ) -> ycoding_core::dots::conversation::SocketFuture<
        '_,
        Result<(), ycoding_core::dots::conversation::SocketError>,
    > {
        Box::pin(async { Ok(()) })
    }
    fn next(
        &mut self,
    ) -> ycoding_core::dots::conversation::SocketFuture<
        '_,
        Option<
            Result<compio_ws::tungstenite::Message, ycoding_core::dots::conversation::SocketError>,
        >,
    > {
        if self.initialized {
            self.next_calls.fetch_add(1, Ordering::SeqCst);
            self.started.wake();
        }
        Box::pin(async move {
            let message = self.incoming.recv().await.ok()?;
            if self.initialized {
                self.received.wake();
            }
            Some(Ok(message))
        })
    }
}

#[compio::test]
async fn conversation_idle_wait_does_not_poll_and_socket_wakes_promptly() {
    use std::time::{Duration, Instant};
    use ycoding_core::dots::conversation::{Connect, RestDriver, Service};
    #[cfg(target_os = "macos")]
    fn cpu_time() -> String {
        let output = std::process::Command::new("ps")
            .args(["-p", &std::process::id().to_string(), "-o", "time="])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();
    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let received = Arc::new(maitake_sync::WaitQueue::new());
    let ping = Arc::new(maitake_sync::WaitQueue::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let connect: Connect = {
        let socket = socket.clone();
        let sender = sender.clone();
        let started = started.clone();
        let received = received.clone();
        let ping = ping.clone();
        let calls = calls.clone();
        Arc::new(move |_| {
            let socket = ConversationSocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                sender: sender.clone(),
                started: started.clone(),
                received: received.clone(),
                ping: ping.clone(),
                next_calls: calls.clone(),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = Arc::new(|_, _| Box::pin(async { panic!("unexpected REST request") }));
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();
    let before = calls.load(Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    let cpu_before = cpu_time();
    ycoding_core::exec::sleep(Duration::from_secs(2)).await;
    #[cfg(target_os = "macos")]
    eprintln!("idle_process_cpu_before={cpu_before} after={}", cpu_time());
    let idle_polls = calls.load(Ordering::SeqCst) - before;
    let sent = Instant::now();
    sender
        .try_send(compio_ws::tungstenite::Message::text("{}"))
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), received.wait())
        .await
        .unwrap()
        .unwrap();
    let latency = sent.elapsed();
    ycoding_core::exec::timeout(Duration::from_secs(12), ping.wait())
        .await
        .unwrap()
        .unwrap();
    attachment.release();
    let retirement = ycoding_core::exec::timeout(Duration::from_millis(100), sender.closed()).await;
    service.close().await.unwrap();
    eprintln!(
        "idle_seconds=2 socket_wait_restarts={idle_polls} socket_wake_us={}",
        latency.as_micros()
    );
    assert_eq!(idle_polls, 0, "idle transport restarted its socket wait");
    assert!(latency < Duration::from_secs(1));
    assert!(retirement.is_ok(), "retired transport stayed connected");
}

#[compio::test]
async fn conversation_failed_dial_times_out_backs_off_and_stops_promptly() {
    use std::time::{Duration, Instant};
    use ycoding_core::dots::conversation::{Connect, RestDriver, Service};

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let connect: Connect = {
        let attempts = attempts.clone();
        let started = started.clone();
        Arc::new(move |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            started.wake();
            Box::pin(std::future::pending())
        })
    };
    let rest: RestDriver = Arc::new(|_, _| Box::pin(async { panic!("unexpected REST request") }));
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();
    let first = Instant::now();
    ycoding_core::exec::timeout(Duration::from_secs(21), started.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(first.elapsed() >= Duration::from_millis(15_900));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    ycoding_core::exec::timeout(Duration::from_secs(3), service.close())
        .await
        .unwrap()
        .unwrap();
}

#[compio::test]
async fn conversation_unanswered_interrupt_returns_unknown_at_its_deadline() {
    use std::time::{Duration, Instant};
    use ycoding_core::dots::conversation::{Connect, Operation, RestDriver, Service};

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();
    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let connect: Connect = {
        let started = started.clone();
        Arc::new(move |_| {
            let socket = ConversationSocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                sender: sender.clone(),
                started: started.clone(),
                received: Arc::new(maitake_sync::WaitQueue::new()),
                ping: Arc::new(maitake_sync::WaitQueue::new()),
                next_calls: Arc::new(AtomicUsize::new(0)),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = Arc::new(|client, request| {
        Box::pin(async move {
            let body = match request.url().path() {
                "/backend-api/tbo" => {
                    r#"{"items":[{"status":"active","id":"dot_test"}],"cursor":null}"#
                }
                "/backend-api/tbo/dot_test/root-thread" => r#"{"root_thread_id":"thread_test"}"#,
                "/backend-api/tbo/dot_test/threads" => r#"{"items":[],"cursor":null}"#,
                path => panic!("unexpected REST path {path}"),
            };
            synthetic_rest_response(client, 200, body).await
        })
    });
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();
    let before = Instant::now();
    let reply = ycoding_core::exec::timeout(
        Duration::from_secs(40),
        service.call(
            Operation::Interrupt,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thread_test")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new().field("turnID", "turn_test").finish(),
                )
                .finish(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(before.elapsed() >= Duration::from_millis(29_900));
    assert_eq!(reply, parse_json(r#"{"outcome":"unknown"}"#).unwrap());
    service.close().await.unwrap();
}

#[compio::test]
async fn native_approval_preserves_exact_labels_and_rechecks_live_explicit_denies() {
    let fixture = NativeFixture::new().await;
    let request = permission::Request::decode(
        &ObjectEncoder::new()
            .field("id", "per_native_approval")
            .field("sessionID", &fixture.root)
            .field("action", "read")
            .field(
                "resources",
                &vec![LosslessString::from("/workspace/project/synthetic")],
            )
            .finish(),
    )
    .unwrap();
    let _pending = fixture.permissions.ask(request, None).unwrap();
    assert_eq!(fixture.permissions.list().len(), 1);
    let channel = fixture.channel("stream_a");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    assert_eq!(candidate.questions.len(), 1);
    assert_eq!(candidate.questions[0].id, "answer");
    assert_eq!(
        candidate.questions[0]
            .options
            .as_ref()
            .unwrap()
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Allow once", "Reject"]
    );
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("answer".into(), vec!["always".into()])])
            )
            .await
            .is_err()
    );
    *fixture.fixture.rules.lock().unwrap() = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"read","resource":"*","effect":"deny"}]"#).unwrap(),
    )
    .unwrap();
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("answer".into(), vec!["Allow once".into()])])
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.permissions.list().len(), 1);
    assert!(fixture.receipts().is_empty());
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([("answer".into(), vec!["Reject".into()])]),
        )
        .await
        .unwrap();
    assert!(fixture.permissions.list().is_empty());
    assert_eq!(fixture.receipts().len(), 1);
}

#[compio::test]
async fn location_generation_retirement_after_the_decision_snapshot_cannot_settle_a_native_form() {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let form = fixture.form("frm_generation");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    let (release, released) = std::sync::mpsc::channel();
    fixture.checks.store(0, Ordering::Release);
    let (notify, checked) = futures_channel::oneshot::channel();
    *fixture.checked.lock().unwrap() = Some((notify, released));
    let pool = ycoding_core::exec::CorePool::new(2).unwrap();
    let settling = pool
        .spawn_round_robin(async move { channel.settle(&candidate.handle, &answer("yes")).await });
    checked.await.unwrap();
    fixture.live.store(false, Ordering::Release);
    release.send(()).unwrap();
    assert!(settling.await.unwrap().is_err());
    pool.shutdown();
    assert_eq!(fixture.forms.state(&form.id).unwrap(), form::State::Pending);
    assert!(fixture.receipts().is_empty());
}

#[compio::test]
async fn hard_guardrail_decisions_are_explicit_once_only_and_native_rejection_is_current_attribution()
 {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let input = || ycoding_core::process::guardrails::Input {
        session_id: fixture.root.clone(),
        action: "shell".into(),
        resources: vec!["rm -rf ~/notes".into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: None,
    };
    let admission = fixture.guardrails.assert(input()).unwrap();
    assert!(admission.request.is_some());
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([("answer".into(), vec!["Allow once".into()])]),
        )
        .await
        .unwrap();
    admission.wait.unwrap().await.unwrap().unwrap().release();
    let admission = fixture.guardrails.assert(input()).unwrap();
    assert!(admission.request.is_some());
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([("answer".into(), vec!["Reject".into()])]),
        )
        .await
        .unwrap();
    assert!(admission.wait.unwrap().await.unwrap().is_err());
    assert_eq!(fixture.receipts().len(), 2);
}

#[compio::test]
async fn custom_guardrail_denies_added_after_projection_cannot_be_overridden_by_native_approval() {
    let fixture = NativeFixture::new().await;
    let admission = fixture
        .guardrails
        .assert(ycoding_core::process::guardrails::Input {
            session_id: fixture.root.clone(),
            action: "file_mutation".into(),
            resources: vec!["/workspace/project/synthetic".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    assert!(admission.request.is_some());
    let channel = fixture.channel("stream_a");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    *fixture.custom_decision.lock().unwrap() = guardrail::RuleDecision::Deny;
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("answer".into(), vec!["Allow once".into()])])
            )
            .await
            .is_err()
    );
    assert_eq!(
        fixture.guardrails.for_session(&fixture.root).unwrap().len(),
        1
    );
    assert!(fixture.receipts().is_empty());
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([("answer".into(), vec!["Reject".into()])]),
        )
        .await
        .unwrap();
    assert!(admission.wait.unwrap().await.unwrap().is_err());
    assert_eq!(fixture.receipts().len(), 1);
}

#[compio::test]
async fn current_incident_admission_rejects_historical_human_attribution_before_resolving_a_model()
{
    let fixture = NativeFixture::new().await;
    let root = fixture.root.clone();
    let result = fixture
        .fixture
        .store
        .submit(move |tx| {
            ycoding_core::model_incident::record::rejection(
                tx,
                &ycoding_schema::model_incident::Id("inc_synthetic".into()),
                &ycoding_core::model_incident::record::GuardrailInput {
                    session_id: root,
                    request_id: guardrail::RequestId::decode(&JsonValue::String(
                        "grq_synthetic".into(),
                    ))
                    .unwrap(),
                    message_id: None,
                    rule_ids: vec!["synthetic".into()],
                    time: 1,
                },
                &ycoding_schema::model_incident::DecidedBy("human".into()),
            )
        })
        .unwrap()
        .wait();
    assert!(result.is_err());
    assert!(fixture.receipts().is_empty());
}

#[compio::test]
async fn recovery_native_delivery_commits_exactly_one_claim_and_receipt() {
    let fixture = NativeFixture::new().await;
    fixture.recovery().await;
    let channel = fixture.channel("stream_a");
    let pending = channel.pending(&fixture.root).await.unwrap();
    assert_eq!(pending.len(), 1);
    let candidate = &pending[0];
    assert_eq!(candidate.questions[0].id, "answer");
    assert_eq!(
        candidate.questions[0]
            .options
            .as_ref()
            .unwrap()
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>(),
        ["Continue", "Stop"]
    );
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([("answer".into(), vec!["Continue".into()])]),
        )
        .await
        .unwrap();
    assert!(fixture.reviews.list(&fixture.root).unwrap().is_empty());
    assert_eq!(fixture.recoveries.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.receipts().len(), 1);
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("answer".into(), vec!["Continue".into()])])
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.recoveries.load(Ordering::Relaxed), 1);
}

#[compio::test]
async fn stream_retirement_while_recovery_delivery_awaits_preserves_the_review_without_a_receipt() {
    let fixture = NativeFixture::new().await;
    fixture.recovery().await;
    let channel = fixture.channel("stream_a");
    let retiring = channel.clone();
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    let (entered_send, entered) = futures_channel::oneshot::channel();
    let (release, held) = futures_channel::oneshot::channel();
    *fixture.recovery_gate.lock().unwrap() = Some((entered_send, held));
    let settling = ycoding_core::exec::spawn(async move {
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("answer".into(), vec!["Continue".into()])]),
            )
            .await
    });
    entered.await.unwrap();
    retiring.retire();
    release.send(()).unwrap();
    assert!(settling.await.unwrap().is_err());
    assert_eq!(fixture.reviews.list(&fixture.root).unwrap().len(), 1);
    assert_eq!(fixture.recoveries.load(Ordering::Relaxed), 0);
    assert!(fixture.receipts().is_empty());
}

fn answer(value: &str) -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        ("value".into(), vec![value.into()]),
        ("action".into(), vec!["Continue".into()]),
    ])
}

#[compio::test]
async fn native_handles_reject_foreign_invalid_replayed_and_retired_candidates_without_consuming_the_owner()
 {
    let fixture = NativeFixture::new().await;
    let form = fixture.form("frm_native_one");
    let channel = fixture.channel("stream_a");
    let foreign = fixture.channel("stream_b");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    assert!(
        foreign
            .settle(&candidate.handle, &answer("value"))
            .await
            .is_err()
    );
    assert!(
        channel
            .settle(&candidate.handle, &BTreeMap::new())
            .await
            .is_err()
    );
    assert_eq!(fixture.forms.state(&form.id).unwrap(), form::State::Pending);
    channel
        .settle(&candidate.handle, &answer("value"))
        .await
        .unwrap();
    assert!(matches!(
        fixture.forms.state(&form.id).unwrap(),
        form::State::Answered(_)
    ));
    assert!(
        channel
            .settle(&candidate.handle, &answer("value"))
            .await
            .is_err()
    );
    let form = fixture.form("frm_native_two");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    channel.retire();
    assert!(
        channel
            .settle(&candidate.handle, &answer("value"))
            .await
            .is_err()
    );
    assert_eq!(fixture.forms.state(&form.id).unwrap(), form::State::Pending);
    let events = fixture
        .fixture
        .store
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::session::EventTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            100,
        )
        .unwrap();
    let receipts = events
        .iter()
        .filter(|event| event.type_.as_str() == Some("session.dots.decision.settled.1"))
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 1);
    let JsonValue::Object(receipt) = &receipts[0].data else {
        unreachable!()
    };
    let source = form::NativeReplySource::decode(receipt.get(&"source".into()).unwrap()).unwrap();
    assert_eq!(source.kind, form::NativeReplyKind::DotsNative);
    assert_eq!(source.client_id.0.as_str(), Some("client_fixture"));
    assert_eq!(source.stream_id.0.as_str(), Some("stream_a"));
    assert_eq!(source.root_session_id, fixture.root);
}

#[compio::test]
async fn off_then_on_profile_replacement_and_archive_retire_old_authority_without_interrupting_admitted_work()
 {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let input = channel
        .prompt(
            &fixture.root,
            "input_one",
            "Synthetic prompt",
            "queue",
            None,
        )
        .await
        .unwrap();
    fixture.backend.active.store(true, Ordering::Release);
    fixture.access.set(false, 1).await.unwrap();
    assert!(
        channel
            .prompt(&fixture.root, "input_two", "No admission", "steer", None)
            .await
            .is_err()
    );
    fixture.access.set(true, 2).await.unwrap();
    assert!(
        channel
            .prompt(&fixture.root, "input_two", "No admission", "steer", None)
            .await
            .is_err()
    );
    assert!(fixture.backend.sessions.pending(&input).unwrap().is_some());
    assert!(fixture.backend.active.load(Ordering::Acquire));
    assert_eq!(fixture.backend.interrupted.load(Ordering::Relaxed), 0);
    let channel = fixture.channel("stream_b");
    let form = fixture.form("frm_native_archive");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    let root = fixture.root.clone();
    fixture
        .fixture
        .store
        .submit(move |tx| {
            let key =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(root.as_lossless())]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.time_archived = Some(3);
            tx.put::<ycoding_store::session::SessionTable>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        channel
            .settle(&candidate.handle, &answer("value"))
            .await
            .is_err()
    );
    assert_eq!(fixture.forms.state(&form.id).unwrap(), form::State::Pending);
}

#[compio::test]
async fn catalogs_do_not_initialize_decision_services_and_roots_exclude_children_archives_and_foreign_ownership()
 {
    let fixture = NativeFixture::new().await;
    fixture
        .fixture
        .session("ses_child", Some("ses_native_root"), 0, false, None);
    let channel = fixture.channel("stream_a");
    assert_eq!(channel.models().await.unwrap().len(), 1);
    assert_eq!(channel.skills().await.unwrap().len(), 1);
    assert_eq!(fixture.backend.calls.load(Ordering::Relaxed), 0);
    let roots = channel.list_roots().await.unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].session.id, fixture.root);
}

#[compio::test]
async fn controller_tools_catalog_and_calls_use_eligible_targets_without_a_source_session() {
    let fixture = NativeFixture::new().await;
    let other = fixture.fixture.session("ses_other", None, 0, false, None);
    fixture
        .fixture
        .store
        .submit(move |tx| {
            use ycoding_store::{KeyPart, project::ProjectTable, session::SessionTable, tuple_key};
            let mut project = tx
                .get::<ProjectTable>(&tuple_key(&[KeyPart::String(&"project".into())]))?
                .unwrap();
            project.id = "other_project".into();
            project.worktree = "/workspace/other".into();
            tx.put::<ProjectTable>(&project)?;
            let mut session = tx
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(other.as_lossless())]))?
                .unwrap();
            session.project_id = project.id;
            session.directory = project.worktree;
            tx.put::<SessionTable>(&session)
        })
        .unwrap()
        .wait()
        .unwrap();
    fixture
        .fixture
        .session("ses_child", Some("ses_native_root"), 0, false, None);
    let channel = fixture.channel("stream_controller_tools");
    let definitions = channel.controller_tools().unwrap();
    assert_eq!(
        definitions
            .iter()
            .filter_map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        [
            "session_list",
            "session_inspect",
            "session_create",
            "session_prompt",
            "session_interrupt",
        ]
    );
    let call = |name: &'static str, args: &str| {
        channel.invoke_controller_tool(name, parse_json(args).unwrap())
    };
    let listed = call("session_list", "{}").await.unwrap();
    let listed: Vec<JsonValue> =
        ycoding_schema::ObjectDecoder::new(&listed, &ycoding_schema::JsonPath::default())
            .unwrap()
            .field("sessions")
            .unwrap();
    assert_eq!(listed.len(), 2);
    let root = call("session_inspect", r#"{"sessionID":"ses_native_root"}"#)
        .await
        .unwrap();
    let other = call("session_inspect", r#"{"sessionID":"ses_other"}"#)
        .await
        .unwrap();
    assert_ne!(root, other);
    let other = ycoding_schema::stringify_json(&other);
    assert!(other.contains(r#""sessionID":"ses_other""#));
    assert!(other.contains(r#""projectID":"other_project""#));
    assert!(other.contains(r#""directory":"/workspace/other""#));
    assert!(other.contains(r#""active":false"#));
    for private_field in [
        "credentialID",
        "accountID",
        "permissionCeiling",
        "metadata",
        "profile",
    ] {
        assert!(!other.contains(private_field));
    }
    let mut admitted_ids = Vec::new();
    for target in ["ses_native_root", "ses_other"] {
        let args = format!(
            r#"{{"sessionID":"{target}","requestID":"coordination_work","text":"Review this work","delivery":"queue"}}"#
        );
        let receipt = call("session_prompt", args.as_str()).await.unwrap();
        assert_eq!(
            receipt,
            call("session_prompt", args.as_str()).await.unwrap()
        );
        let path = ycoding_schema::JsonPath::default();
        let receipt = ycoding_schema::ObjectDecoder::new(&receipt, &path).unwrap();
        let id = receipt.field("messageID").unwrap();
        let pending = fixture.backend.sessions.pending(&id).unwrap().unwrap();
        assert_eq!(pending.session_id.as_str(), Some(target));
        assert_eq!(
            pending.delivery.as_ref().and_then(|value| value.as_str()),
            Some("queue")
        );
        admitted_ids.push(id);
    }
    assert_ne!(admitted_ids[0], admitted_ids[1]);
    assert_eq!(
        call("session_inspect", r#"{"sessionID":"ses_child"}"#).await,
        Err(Error::Unavailable)
    );
    assert_eq!(
        call(
            "session_prompt",
            r#"{"sessionID":"ses_child","requestID":"work","text":"Child"}"#
        )
        .await,
        Err(Error::Unavailable)
    );
    assert_eq!(
        call("session_interrupt", r#"{"sessionID":"ses_child"}"#).await,
        Err(Error::Unavailable)
    );
    assert_eq!(fixture.backend.interrupted.load(Ordering::Relaxed), 0);
    call("session_interrupt", r#"{"sessionID":"ses_other"}"#)
        .await
        .unwrap();
    assert_eq!(fixture.backend.interrupted.load(Ordering::Relaxed), 1);
}

#[compio::test]
async fn controller_tools_list_pages_without_loading_root_snapshots() {
    let fixture = NativeFixture::new().await;
    for index in 0..49 {
        fixture
            .fixture
            .session(&format!("ses_paged_{index:02}"), None, 0, false, None);
    }
    let channel = fixture.channel("stream_controller_pages");
    let path = ycoding_schema::JsonPath::default();
    let first = channel
        .invoke_controller_tool("session_list", parse_json("{}").unwrap())
        .await
        .unwrap();
    let first = ycoding_schema::ObjectDecoder::new(&first, &path).unwrap();
    let cursor: session::Id = first.field("nextCursor").unwrap();
    let second = channel
        .invoke_controller_tool(
            "session_list",
            ObjectEncoder::new().field("after", &cursor).finish(),
        )
        .await
        .unwrap();
    let second = ycoding_schema::ObjectDecoder::new(&second, &path).unwrap();
    assert_eq!(second.optional::<session::Id>("nextCursor").unwrap(), None);
    let mut seen = std::collections::BTreeSet::new();
    for page in [first, second] {
        let sessions: Vec<JsonValue> = page.field("sessions").unwrap();
        assert_eq!(sessions.len(), 25);
        for session in sessions {
            let id: session::Id = ycoding_schema::ObjectDecoder::new(&session, &path)
                .unwrap()
                .field("sessionID")
                .unwrap();
            assert!(seen.insert(id));
        }
    }
    assert_eq!(fixture.backend.calls.load(Ordering::Relaxed), 0);
}

fn archive_row(fixture: &NativeFixture, id: &str) {
    let id = LosslessString::from(id);
    fixture
        .fixture
        .store
        .submit(move |tx| {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&id)]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .expect("synthetic session row");
            row.time_archived = Some(2);
            tx.put::<ycoding_store::session::SessionTable>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn controller_tools_list_pages_eligible_roots_past_interleaved_children_and_archives() {
    let fixture = NativeFixture::new().await;
    for index in 0..49 {
        let root = format!("ses_sparse_{index:02}");
        fixture.fixture.session(&root, None, 0, false, None);
        for child in 0..8 {
            fixture.fixture.session(
                &format!("{root}_child_{child}"),
                Some(root.as_str()),
                0,
                false,
                None,
            );
        }
        let archived = format!("{root}_archived");
        fixture.fixture.session(&archived, None, 0, false, None);
        archive_row(&fixture, &archived);
    }
    let channel = fixture.channel("stream_controller_sparse");
    let path = ycoding_schema::JsonPath::default();
    let first = channel
        .invoke_controller_tool("session_list", parse_json("{}").unwrap())
        .await
        .unwrap();
    let first = ycoding_schema::ObjectDecoder::new(&first, &path).unwrap();
    let cursor: session::Id = first.field("nextCursor").unwrap();
    let second = channel
        .invoke_controller_tool(
            "session_list",
            ObjectEncoder::new().field("after", &cursor).finish(),
        )
        .await
        .unwrap();
    let second = ycoding_schema::ObjectDecoder::new(&second, &path).unwrap();
    assert_eq!(second.optional::<session::Id>("nextCursor").unwrap(), None);
    let mut seen = Vec::new();
    for page in [first, second] {
        let sessions: Vec<JsonValue> = page.field("sessions").unwrap();
        assert_eq!(sessions.len(), 25);
        for session in sessions {
            let id: session::Id = ycoding_schema::ObjectDecoder::new(&session, &path)
                .unwrap()
                .field("sessionID")
                .unwrap();
            seen.push(id.as_lossless().to_utf8().unwrap());
        }
    }
    assert_eq!(cursor.as_lossless().to_utf8().unwrap(), seen[24]);
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        seen.iter()
            .all(|id| !id.contains("_child_") && !id.ends_with("_archived"))
    );
    assert_eq!(seen.len(), 50);
    assert_eq!(fixture.backend.calls.load(Ordering::Relaxed), 0);
}

#[compio::test]
async fn native_pending_reads_only_admitted_members_of_the_requested_root_family() {
    let fixture = NativeFixture::new().await;
    let other = fixture
        .fixture
        .session("ses_other_root", None, 0, false, None);
    let task = fixture
        .orchestration
        .launch(orchestration::LaunchInput {
            parent_id: fixture.root.clone(),
            source: ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_synthetic_scope")
                        .unwrap(),
                    call_id: "call_synthetic_scope".into(),
                },
            ),
            invocation_id: "call_synthetic_scope".into(),
            description: "Synthetic scoped child".into(),
            prompt: "Inspect synthetic input".into(),
            depth_limit: 2,
            prepared: orchestration::Prepared {
                agent: "explore".into(),
                caller_permissions: permission::Ruleset::decode(&parse_json("[]").unwrap())
                    .unwrap(),
                model: model::Ref::decode(
                    &parse_json(r#"{"providerID":"fixture","id":"fixture"}"#).unwrap(),
                )
                .unwrap(),
                profile_binding: None,
            },
            guardrails: fixture.guardrails.clone(),
        })
        .await
        .unwrap();
    fixture
        .orchestration
        .question(&task.session_id, "Which synthetic scope?", None)
        .await
        .unwrap();
    let channel = fixture.channel("stream_scope");
    assert_eq!(channel.pending(&fixture.root).await.unwrap().len(), 1);
    assert!(channel.pending(&other).await.unwrap().is_empty());
    archive_row(&fixture, task.session_id.as_lossless().as_str().unwrap());
    assert!(channel.pending(&fixture.root).await.unwrap().is_empty());
    assert_eq!(channel.list_roots().await.unwrap().len(), 2);
}

#[compio::test]
async fn controller_tools_validate_arguments_and_use_normal_native_creation() {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_controller_create");
    let call = |name: &'static str, args: &str| {
        channel.invoke_controller_tool(name, parse_json(args).unwrap())
    };
    let created = call("session_create", r#"{"requestID":"controller_create","directory":"/workspace/project","title":"Controller root"}"#).await.unwrap();
    let path = ycoding_schema::JsonPath::default();
    let id = ycoding_schema::ObjectDecoder::new(&created, &path)
        .unwrap()
        .field("sessionID")
        .unwrap();
    let session = fixture.backend.sessions.get(&id).unwrap().unwrap();
    assert_eq!(session.title.as_str(), Some("Controller root"));
    assert_eq!(session.parent_id, None);
    assert_eq!(session.origin, Some(session::Origin::DotsExecutor));
    assert_eq!(
        call(
            "session_create",
            r#"{"requestID":"unsupported_location","directory":"/unknown"}"#
        )
        .await,
        Err(Error::Unavailable)
    );
    for (name, args) in [
        ("execute", "{}"),
        ("session_list", "[]"),
        ("session_list", r#"{"sessionID":"ses_native_root"}"#),
        ("session_list", r#"{"after":null}"#),
        ("session_inspect", "{}"),
        (
            "session_create",
            r#"{"requestID":"controller_create","directory":"relative"}"#,
        ),
        (
            "session_prompt",
            r#"{"sessionID":"ses_native_root","requestID":"work","text":"hello","delivery":"send"}"#,
        ),
        (
            "session_prompt",
            r#"{"sessionID":"ses_native_root","requestID":"work","text":"hello","accountID":"custom"}"#,
        ),
        ("session_interrupt", r#"{"sessionID":1}"#),
    ] {
        assert_eq!(
            call(name, args).await,
            Err(Error::InvalidInput),
            "{name} {args}"
        );
    }
}

#[compio::test]
async fn controller_tools_apply_global_capabilities_to_discovery_and_invocation() {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_controller_policy");
    assert_eq!(channel.controller_tools().unwrap().len(), 5);
    std::fs::write(
        &fixture.profile_file,
        r#"{"dots":{"enabled":true,"profile":"selected"},"capabilities":{"tools":{"deny":["session_interrupt"]}}}"#,
    ).unwrap();
    let catalog = channel.controller_tools().unwrap();
    assert_eq!(catalog.len(), 4);
    assert!(
        catalog
            .iter()
            .all(|tool| tool.name.as_str() != Some("session_interrupt"))
    );
    assert_eq!(
        channel
            .invoke_controller_tool(
                "session_interrupt",
                parse_json(r#"{"sessionID":"ses_native_root"}"#).unwrap()
            )
            .await,
        Err(Error::InvalidInput)
    );
    assert_eq!(fixture.backend.interrupted.load(Ordering::Relaxed), 0);
}

#[compio::test]
async fn controller_tools_fail_closed_when_channel_retires_or_access_is_turned_off() {
    let fixture = NativeFixture::new().await;
    let retired = fixture.channel("stream_controller_retired");
    let channel = fixture.channel("stream_controller_off");
    retired.controller_tools().unwrap();
    retired.retire();
    assert!(matches!(
        retired.controller_tools(),
        Err(Error::Unavailable)
    ));
    fixture.access.set(false, 1).await.unwrap();
    assert!(matches!(
        channel.controller_tools(),
        Err(Error::Unavailable)
    ));
    assert_eq!(
        channel
            .invoke_controller_tool(
                "session_interrupt",
                parse_json(r#"{"sessionID":"ses_native_root"}"#).unwrap()
            )
            .await,
        Err(Error::Unavailable)
    );
    fixture.access.set(true, 2).await.unwrap();
    assert_eq!(
        channel
            .invoke_controller_tool("session_list", parse_json("{}").unwrap())
            .await,
        Err(Error::Unavailable)
    );
    assert_eq!(fixture.backend.interrupted.load(Ordering::Relaxed), 0);
    assert_eq!(
        fixture
            .channel("stream_controller_current")
            .controller_tools()
            .unwrap()
            .len(),
        5
    );
}

#[compio::test]
async fn native_root_listing_isolates_snapshot_failures_and_keeps_other_roots_readable() {
    let fixture = NativeFixture::new().await;
    fixture
        .fixture
        .session("ses_native_other", None, 0, false, None);
    fixture
        .backend
        .failing_selections
        .lock()
        .unwrap()
        .insert("ses_native_root".into());
    let channel = fixture.channel("stream_snapshot_error");
    let roots = channel.list_roots().await.unwrap();
    let mut ids = roots
        .iter()
        .map(|root| root.session.id.as_lossless().to_utf8().unwrap())
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, ["ses_native_other", "ses_native_root"]);
    let broken = roots
        .iter()
        .find(|root| root.session.id == fixture.root)
        .unwrap();
    assert!(broken.snapshot_error);
    assert!(!broken.active);
    assert!(broken.waiting.is_empty());
    assert_eq!(broken.selected_model, None);
    let other = roots
        .iter()
        .find(|root| root.session.id != fixture.root)
        .unwrap();
    assert!(!other.snapshot_error);
    let other_id = other.session.id.clone();
    assert_eq!(
        channel
            .get_root(&other_id)
            .await
            .unwrap()
            .map(|root| root.session.id),
        Some(other_id.clone())
    );
    assert_eq!(
        channel.read_root(&other_id).await.unwrap().messages.len(),
        0
    );
    assert!(channel.get_root(&fixture.root).await.is_err());
    assert!(channel.read_root(&fixture.root).await.is_err());
}

#[compio::test]
async fn native_root_listing_revalidates_roots_whose_snapshots_fail() {
    let fixture = NativeFixture::new().await;
    fixture
        .fixture
        .session("ses_native_other", None, 0, false, None);
    fixture
        .backend
        .archiving_selections
        .lock()
        .unwrap()
        .insert("ses_native_root".into());
    fixture
        .backend
        .failing_selections
        .lock()
        .unwrap()
        .insert("ses_native_root".into());
    let channel = fixture.channel("stream_snapshot_revalidate");
    let roots = channel.list_roots().await.unwrap();
    assert_eq!(roots.len(), 1);
    assert_ne!(roots[0].session.id, fixture.root);
    assert!(!roots[0].snapshot_error);
}

#[compio::test]
async fn prompt_and_create_retries_share_durable_identity_and_native_source_is_pinned() {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let first = channel
        .prompt(&fixture.root, "input_one", "First text", "queue", None)
        .await
        .unwrap();
    let retried = channel
        .prompt(
            &fixture.root,
            "input_one",
            "Different retry text",
            "steer",
            None,
        )
        .await
        .unwrap();
    assert_eq!(first, retried);
    let pending = fixture.backend.sessions.pending(&first).unwrap().unwrap();
    let session_pending::Info::User(pending) = session_pending::Info::decode(
        &ObjectEncoder::new()
            .field("type", "user")
            .field("id", &pending.id)
            .field("sessionID", &pending.session_id)
            .field("admittedSeq", &(pending.admitted_seq as f64))
            .field("timeCreated", &(pending.time_created as f64))
            .optional("delivery", &pending.delivery)
            .field("data", &pending.data)
            .finish(),
    )
    .unwrap() else {
        unreachable!()
    };
    assert_eq!(pending.data.text.as_str(), Some("First text"));
    let metadata = pending.data.metadata.unwrap();
    let source =
        form::NativeReplySource::decode(metadata.get(&"nativeSource".into()).unwrap()).unwrap();
    assert_eq!(source.request_id.0.as_str(), Some("input_one"));
    let root = channel
        .create_root(
            "create_one",
            "/workspace/project",
            Some("Synthetic root"),
            None,
        )
        .await
        .unwrap();
    let retry = channel
        .create_root(
            "create_one",
            "/workspace/project",
            Some("Retry title"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(root.session.id, retry.session.id);
    assert_eq!(root.session.title, retry.session.title);
    assert!(
        channel
            .create_root("create_two", "/not-a-recorded-directory", None, None)
            .await
            .is_err()
    );
}

#[path = "support/catalog.rs"]
pub mod provider_wire;

#[compio::test]
async fn native_executor_followup_keeps_the_admitted_prompt_and_excludes_sibling_input() {
    use ycoding_core::{
        resources::{
            agent, attachment_store, catalog::Catalog, domain_state::DomainState, tool_output_store,
        },
        session::runner::{Clock, Local, Services, WallClock},
        tools::registry::Registry,
    };
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let first = channel
        .create_root("prefix_one", "/workspace/project", None, None)
        .await
        .unwrap()
        .session;
    let sibling = channel
        .create_root("prefix_two", "/workspace/project", None, None)
        .await
        .unwrap()
        .session;
    assert_eq!(first.origin, Some(session::Origin::DotsExecutor));
    assert_eq!(sibling.origin, first.origin);
    assert_ne!(first.id, sibling.id);
    let reply = concat!(
        r#"data: {"id":"reply","choices":[{"index":0,"delta":{"content":"Acknowledged"},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"id":"reply","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        "\n\ndata: [DONE]\n\n"
    );
    let server = provider_wire::Fixture::new(vec![(200, reply.into()); 3]).await;
    let mut catalog = Catalog::default();
    let config = serde_json::json!({
        "model":{"providerID":"fixture","model":"code"},
        "providers":{"fixture":{"package":"@ycoding-ai/ai/providers/openai-compatible",
            "settings":{"apiKey":"fixture-key","baseURL":server.base},
            "models":{"code":{"name":"Code","capabilities":{"input":["text"],"output":["text"]}}}}}
    });
    catalog
        .configure(&[parse_json(&config.to_string()).unwrap()])
        .unwrap();
    let clock = Arc::new(WallClock);
    let roots = config::Roots::development(&fixture.directory).unwrap();
    let tools = Arc::new(Registry::new(
        Arc::new(tool_output_store::Store::new(&roots)),
        None,
        Default::default(),
        Arc::new(|a, b| a.cmp(b)),
    ));
    let mut role = agent::empty("test".into());
    role.system = Some("Use the current executor only".into());
    let sessions = &fixture.backend.sessions;
    let client = fixture.fixture.store.client();
    let coordinator = run_coordinator::Coordinator::new(Arc::new(Local::new(Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        store: sessions.clone(),
        events: ycoding_core::event_feed::Feed::attach(&client),
        location: first.location.clone(),
        models: Arc::new(ycoding_core::resources::model::Resolver::new(catalog)),
        agents: DomainState::new(agent::Service::new(vec![role])),
        credentials: credential::Service::new(client),
        tools,
        attachments: Arc::new(
            attachment_store::Store::new(fixture.directory.join("attachments")).unwrap(),
        ),
        instructions: vec![],
        analysis: None,
        clock,
        executor: Arc::new(ycoding_ai::route::Executor::new(
            ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: Default::default(),
        guardrails: fixture.guardrails.clone(),
        helpers: Default::default(),
        skill_resolver: None,
        snapshots: None,
        configuration: None,
        image_analyzer: None,
        extensions: vec![],
        session_tools: None,
        claude: None,
        auth: None,
    })));
    for (owner, input, question) in [
        (&first.id, "native_a", "First executor question"),
        (&sibling.id, "native_b", "Sibling private question"),
        (&first.id, "native_c", "Follow-up executor question"),
    ] {
        let admitted = channel
            .prompt(owner, input, question, "steer", None)
            .await
            .unwrap();
        let retry = channel
            .prompt(owner, input, "Discarded retry text", "steer", None)
            .await
            .unwrap();
        assert_eq!(retry, admitted);
        coordinator.run(owner).await.unwrap();
        assert!(sessions.pending_list(owner).unwrap().is_empty());
        assert!(sessions.pending(&admitted).unwrap().is_none());
    }
    coordinator.shutdown().await.unwrap();
    let bodies = server
        .finish()
        .await
        .into_iter()
        .map(|request| {
            let (headers, body) = request.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("POST /chat/completions HTTP/"));
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-key")
            );
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["model"], "code");
            assert!(
                body["prompt_cache_key"]
                    .as_str()
                    .is_some_and(|key| !key.is_empty())
            );
            assert!(!body.to_string().contains("Discarded retry text"));
            body
        })
        .collect::<Vec<_>>();
    let [opening, other, next] = bodies.as_slice() else {
        panic!("three executor requests")
    };
    assert_ne!(opening["prompt_cache_key"], other["prompt_cache_key"]);
    for key in ["tools", "prompt_cache_key"] {
        assert_eq!(opening.get(key), next.get(key), "{key}");
    }
    let sent = opening["messages"].as_array().unwrap();
    let followup = next["messages"].as_array().unwrap();
    assert!(followup.len() > sent.len());
    assert!(followup.starts_with(sent));
    assert!(
        opening["messages"]
            .to_string()
            .contains("Use the current executor only")
    );
    assert!(
        opening["messages"]
            .to_string()
            .contains("First executor question")
    );
    assert!(
        other["messages"]
            .to_string()
            .contains("Sibling private question")
    );
    assert!(
        !other["messages"]
            .to_string()
            .contains("First executor question")
    );
    let text = next["messages"].to_string();
    for expected in [
        "First executor question",
        "Acknowledged",
        "Follow-up executor question",
    ] {
        assert_eq!(text.matches(expected).count(), 1);
    }
    assert!(!text.contains("Sibling private question"));
}

#[compio::test]
async fn native_root_creation_marks_the_executor_origin_on_the_event_row_and_info_and_retries_keep_it()
 {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let root = channel
        .create_root(
            "origin_one",
            "/workspace/project",
            Some("Executor root"),
            None,
        )
        .await
        .unwrap();
    let retry = channel
        .create_root(
            "origin_one",
            "/workspace/project",
            Some("Retry title"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(root.session.id, retry.session.id);
    assert_eq!(root.session.origin, Some(session::Origin::DotsExecutor));
    assert_eq!(retry.session.origin, Some(session::Origin::DotsExecutor));
    let id = root.session.id.clone();
    assert_eq!(
        fixture.backend.sessions.get(&id).unwrap().unwrap().origin,
        Some(session::Origin::DotsExecutor)
    );
    let snapshot = fixture.fixture.store.snapshot().unwrap();
    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(id.as_lossless())]);
    let row = snapshot
        .get::<ycoding_store::session::SessionTable>(&key)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.origin.as_ref().and_then(|origin| origin.as_str()),
        Some("dots-executor")
    );
    let created = snapshot
        .scan::<ycoding_store::session::EventTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            256,
        )
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.type_.as_str() == Some("session.created.2")
                && event.aggregate_id.as_str() == id.as_lossless().as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(created.len(), 1);
    let data = ycoding_schema::stringify_json(&created[0].data);
    assert!(data.contains(r#""origin":"dots-executor""#), "{data}");
    assert!(data.contains(r#""scope":"bound""#), "{data}");
    assert_eq!(
        fixture
            .backend
            .sessions
            .get(&fixture.root)
            .unwrap()
            .unwrap()
            .origin,
        None
    );
}

#[compio::test]
async fn trusted_global_configuration_cannot_be_replaced_by_location_documents_or_caller_profile_fallback()
 {
    let fixture = NativeFixture::new().await;
    std::fs::write(&fixture.profile_file, r#"{"dots":{"enabled":false}}"#).unwrap();
    assert_eq!(
        fixture.host.configuration().unwrap(),
        Configuration::Disabled
    );
    assert!(
        fixture
            .host
            .credential("selected", None)
            .await
            .unwrap()
            .is_none()
    );
    std::fs::write(&fixture.profile_file, r#"{"dots":{"enabled":true}}"#).unwrap();
    assert_eq!(
        fixture.host.configuration().unwrap(),
        Configuration::Disabled
    );
    std::fs::write(&fixture.profile_file, "{").unwrap();
    assert_eq!(
        fixture.host.configuration().unwrap(),
        Configuration::Disabled
    );
}

#[compio::test]
async fn catalogs_merge_each_eligible_location_and_recheck_root_authority_after_waiting() {
    let fixture = NativeFixture::new().await;
    let other = fixture
        .fixture
        .session("ses_native_other", None, 0, false, None);
    let other_copy = other.clone();
    fixture
        .fixture
        .store
        .submit(move |tx| {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                other_copy.as_lossless(),
            )]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.directory = "/workspace/another".into();
            tx.put::<ycoding_store::session::SessionTable>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let channel = fixture.channel("stream_a");
    let models = channel.models().await.unwrap();
    assert_eq!(models.len(), 2);
    assert!(models.iter().any(|model| model.id == "/workspace/another"));
    assert!(models.iter().any(|model| model.id == "/workspace/project"));
    assert_eq!(fixture.backend.calls.load(Ordering::Relaxed), 0);
    let (started, waiting) = futures_channel::oneshot::channel();
    let (release, released) = futures_channel::oneshot::channel();
    *fixture.backend.pause_catalog.lock().unwrap() = Some((started, released));
    let reading = channel.clone();
    let result = ycoding_core::exec::spawn(async move { reading.models().await });
    waiting.await.unwrap();
    let root = fixture.root.clone();
    fixture
        .fixture
        .store
        .submit(move |tx| {
            for id in [root, other] {
                let key =
                    ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(id.as_lossless())]);
                let mut row = tx
                    .get::<ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                row.time_archived = Some(9);
                tx.put::<ycoding_store::session::SessionTable>(&row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    release.send(()).unwrap();
    assert!(result.await.unwrap().unwrap().is_empty());
    assert_eq!(fixture.backend.calls.load(Ordering::Relaxed), 0);
}

#[compio::test]
async fn replacing_the_selected_account_invalidates_pinned_candidates_without_consuming_the_form() {
    let fixture = NativeFixture::new().await;
    let channel = fixture.channel("stream_a");
    let form = fixture.form("frm_account");
    let candidate = channel.pending(&fixture.root).await.unwrap().remove(0);
    credential::Service::new(fixture.fixture.store.client()).create("credential_replacement".into(), "openai".into(), Some("selected".into()), ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-replacement-access","refresh":"synthetic-replacement-refresh","expires":9007199254740000,"metadata":{"accountID":"another-synthetic-account"}}"#).unwrap()).unwrap(), 2).await.unwrap();
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([
                    ("action".into(), vec!["Continue".into()]),
                    ("value".into(), vec!["yes".into()])
                ])
            )
            .await
            .is_err()
    );
    assert_eq!(
        fixture.forms.list(Some(fixture.root.as_lossless())).len(),
        1
    );
    assert_eq!(
        fixture.forms.list(Some(fixture.root.as_lossless()))[0].id,
        form.id
    );
    assert!(fixture.receipts().is_empty());
    assert!(
        fixture
            .host
            .credential("selected", None)
            .await
            .unwrap()
            .is_none()
    );
}

#[compio::test]
async fn deferred_review_reply_commits_its_decision_continuation_and_native_receipt_together() {
    let fixture = NativeFixture::new().await;
    let item = fixture
        .reviews
        .open(review::OpenInput {
            session_id: fixture.root.clone(),
            kind: ycoding_schema::session_review::Kind::Question,
            reason: ycoding_schema::session_review::Reason::DeferEntry,
            choice: None,
            confidence: None,
            grades: None,
            origin: ycoding_schema::session_review::Origin::Request {
                request_id: "synthetic_review".into(),
                executor: false,
            },
            payload: ycoding_schema::session_review::Payload::Form(
                ycoding_schema::session_review::FormPayload {
                    title: "Synthetic review".into(),
                    fields: Vec::<form::Field>::decode(
                        &parse_json(r#"[{"type":"string","key":"value","required":true}]"#)
                            .unwrap(),
                    )
                    .unwrap(),
                    question_tool: false,
                    coordination_escalation: None,
                },
            ),
            limit: 8,
            conversion: false,
            created: 4,
        })
        .await
        .unwrap();
    let channel = fixture.channel("stream_a");
    let pending = channel.pending(&fixture.root).await.unwrap();
    assert_eq!(pending.len(), 1);
    let candidate = &pending[0];
    assert!(
        channel
            .settle(
                &candidate.handle,
                &BTreeMap::from([("value".into(), vec!["yes".into()])])
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.reviews.list(&fixture.root).unwrap().len(), 1);
    assert!(fixture.receipts().is_empty());
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([
                ("action".into(), vec!["Continue".into()]),
                ("value".into(), vec!["yes".into()]),
            ]),
        )
        .await
        .unwrap();
    assert!(fixture.reviews.list(&fixture.root).unwrap().is_empty());
    assert_eq!(
        fixture
            .backend
            .sessions
            .pending_list(&fixture.root)
            .unwrap()
            .len(),
        1
    );
    let receipts = fixture.receipts();
    assert_eq!(receipts.len(), 1);
    assert!(
        ycoding_schema::stringify_json(&receipts[0])
            .contains(item.deferral.item_id.as_lossless().as_str().unwrap())
    );
    assert!(
        channel
            .settle(&candidate.handle, &BTreeMap::new())
            .await
            .is_err()
    );
}

#[compio::test]
async fn an_unreusable_browser_identity_does_not_consume_a_review_grant() {
    use ycoding_core::tools::{
        context::{Context, policy::LeafPolicy},
        policy::Reviews,
    };
    use ycoding_schema::session_review::{Decision, Kind, Origin, Payload, Reason};
    let fixture = NativeFixture::new().await;
    let permissions = fixture.permissions.clone().with_reviews(
        Reviews {
            service: fixture.reviews.clone(),
            limit: 8,
        },
        "/workspace/project".into(),
    );
    let metadata = match parse_json(r#"{"operationDigest":"synthetic-browser-operation"}"#).unwrap()
    {
        JsonValue::Object(value) => value,
        _ => unreachable!(),
    };
    let resources = vec!["https://example.test".into()];
    let fingerprint = review::fingerprint(&review::FingerprintInput {
        action: "browser_read".into(),
        resources: resources.clone(),
        workdir: "/workspace/project".into(),
        rule_ids: vec![],
        metadata: Some(metadata.clone()),
    });
    let item = fixture
        .reviews
        .open(review::OpenInput {
            session_id: fixture.root.clone(),
            kind: Kind::Permission,
            reason: Reason::DeferEntry,
            choice: None,
            confidence: None,
            grades: None,
            origin: Origin::Request {
                request_id: "per_browser_fixture".into(),
                executor: false,
            },
            payload: Payload::decode(
                &ycoding_schema::ObjectEncoder::new()
                    .field("type", "permission")
                    .field("action", "browser_read")
                    .field("resources", &resources)
                    .field("fingerprint", &fingerprint)
                    .field("fingerprintVersion", &2.0_f64)
                    .field("requestID", "per_browser_fixture")
                    .finish(),
            )
            .unwrap(),
            limit: 8,
            conversion: false,
            created: 4,
        })
        .await
        .unwrap();
    fixture
        .reviews
        .decide(review::DecideInput {
            session_id: fixture.root.clone(),
            item_id: item.deferral.item_id,
            decision: Decision::decode(
                &parse_json(r#"{"kind":"permission","reply":"once"}"#).unwrap(),
            )
            .unwrap(),
            now: 5,
        })
        .await
        .unwrap();
    let policy = LeafPolicy {
        permissions: permissions.clone(),
        guardrails: fixture.guardrails.clone(),
    };
    let context = Context::new("ses_native_root", "test", "msg_browser", "call_browser").unwrap();
    let mut pending = Box::pin(policy.assert_with_review(
        &context,
        "browser_read",
        resources.clone(),
        vec![],
        Some(metadata.clone()),
        false,
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        assert!(matches!(
            std::future::poll_fn(|context| std::task::Poll::Ready(std::future::Future::poll(
                pending.as_mut(),
                context
            )))
            .await,
            std::task::Poll::Pending
        ));
        if !permissions.for_session(&fixture.root).is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for pending permission admission"
        );
        ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(permissions.for_session(&fixture.root).len(), 1);
    drop(pending);
    assert!(permissions.for_session(&fixture.root).is_empty());
    ycoding_core::exec::timeout(
        std::time::Duration::from_secs(3),
        policy.assert_with_review(
            &context,
            "browser_read",
            resources,
            vec![],
            Some(metadata),
            true,
        ),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert!(
        !fixture
            .reviews
            .consume(
                &fixture.root,
                review::GrantKind::Permission,
                &fingerprint,
                6
            )
            .await
            .unwrap()
    );
}

#[compio::test]
async fn child_question_reply_preserves_direct_parent_ownership_and_admits_exactly_one_continuation()
 {
    let fixture = NativeFixture::new().await;
    let task = fixture
        .orchestration
        .launch(orchestration::LaunchInput {
            parent_id: fixture.root.clone(),
            source: ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_synthetic_parent")
                        .unwrap(),
                    call_id: "call_synthetic_child".into(),
                },
            ),
            invocation_id: "call_synthetic_child".into(),
            description: "Synthetic child".into(),
            prompt: "Inspect synthetic input".into(),
            depth_limit: 2,
            prepared: orchestration::Prepared {
                agent: "explore".into(),
                caller_permissions: permission::Ruleset::decode(&parse_json("[]").unwrap())
                    .unwrap(),
                model: model::Ref::decode(
                    &parse_json(r#"{"providerID":"fixture","id":"fixture"}"#).unwrap(),
                )
                .unwrap(),
                profile_binding: None,
            },
            guardrails: fixture.guardrails.clone(),
        })
        .await
        .unwrap();
    let asked = fixture
        .orchestration
        .question(&task.session_id, "Which synthetic option?", None)
        .await
        .unwrap();
    assert!(!asked.auto_answered);
    let channel = fixture.channel("stream_a");
    let pending = channel.pending(&fixture.root).await.unwrap();
    assert_eq!(pending.len(), 1);
    let candidate = &pending[0];
    assert_eq!(
        candidate.thread_id,
        fixture.root.as_lossless().to_utf8().unwrap()
    );
    assert!(candidate.id.contains("child"));
    let before = fixture
        .backend
        .sessions
        .pending_list(&task.session_id)
        .unwrap()
        .len();
    channel
        .settle(
            &candidate.handle,
            &BTreeMap::from([
                ("action".into(), vec!["Continue".into()]),
                ("value".into(), vec!["First synthetic option".into()]),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .backend
            .sessions
            .pending_list(&task.session_id)
            .unwrap()
            .len(),
        before
    );
    assert!(fixture.receipts().is_empty());
    let next = channel.pending(&fixture.root).await.unwrap().remove(0);
    channel
        .settle(
            &next.handle,
            &BTreeMap::from([("action".into(), vec!["Skip field".into()])]),
        )
        .await
        .unwrap();
    assert!(
        fixture.orchestration.list(&fixture.root).unwrap()[0]
            .question
            .is_none()
    );
    assert_eq!(
        fixture
            .backend
            .sessions
            .pending_list(&task.session_id)
            .unwrap()
            .len(),
        before + 1
    );
    assert_eq!(fixture.receipts().len(), 1);
    assert!(
        channel
            .settle(&candidate.handle, &BTreeMap::new())
            .await
            .is_err()
    );
}

fn notified() -> (
    Arc<std::sync::Mutex<Vec<session::Id>>>,
    ycoding_core::dots::native::EscalationListener,
) {
    let roots = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = roots.clone();
    (
        roots,
        Arc::new(move |root: &session::Id| sink.lock().unwrap().push(root.clone())),
    )
}

#[compio::test]
async fn rename_appends_one_gated_event_and_refuses_blank_titles_children_and_retired_authority() {
    let fixture = NativeFixture::new().await;
    let child =
        fixture
            .fixture
            .session("ses_native_child", Some("ses_native_root"), 0, false, None);
    let channel = fixture.channel("stream_rename");
    assert_eq!(channel.profile().unwrap(), "selected");
    assert!(matches!(
        channel.rename_root(&fixture.root, "   ").await,
        Err(Error::InvalidInput)
    ));
    assert!(matches!(
        channel
            .rename_root(&fixture.root, "\u{feff}\u{a0}\u{2028}")
            .await,
        Err(Error::InvalidInput)
    ));
    assert!(matches!(
        channel
            .prompt(
                &fixture.root,
                "input_blank",
                "\u{feff} \u{a0}",
                "steer",
                None
            )
            .await,
        Err(Error::InvalidInput)
    ));
    assert_eq!(fixture.event_count("session.renamed.1", &fixture.root), 0);
    channel.rename_root(&fixture.root, "\u{85}").await.unwrap();
    assert_eq!(fixture.event_count("session.renamed.1", &fixture.root), 1);
    channel
        .rename_root(&fixture.root, "  Renamed ")
        .await
        .unwrap();
    let title = fixture
        .backend
        .sessions
        .get(&fixture.root)
        .unwrap()
        .unwrap()
        .title;
    assert_eq!(title.as_str(), Some("  Renamed "));
    assert_eq!(fixture.event_count("session.renamed.1", &fixture.root), 2);
    assert!(channel.rename_root(&child, "Child").await.is_err());
    assert_eq!(fixture.event_count("session.renamed.1", &child), 0);
    fixture.access.set(false, 1).await.unwrap();
    assert!(channel.profile().is_err());
    assert!(channel.rename_root(&fixture.root, "After").await.is_err());
    assert_eq!(fixture.event_count("session.renamed.1", &fixture.root), 2);
}

#[compio::test]
async fn archive_retires_its_subscription_hides_the_root_and_unarchive_restores_it_once() {
    let fixture = NativeFixture::new().await;
    let child =
        fixture
            .fixture
            .session("ses_native_child", Some("ses_native_root"), 0, false, None);
    let channel = fixture.channel("stream_archive");
    let retired = Arc::new(AtomicBool::new(false));
    let flag = retired.clone();
    let _subscription = channel
        .subscribe(
            &fixture.root,
            Arc::new(|_| {}),
            Some(Box::new(move || flag.store(true, Ordering::Release))),
        )
        .unwrap();
    assert!(channel.archive_root(&child).await.is_err());
    assert_eq!(fixture.event_count("session.archived.2", &child), 0);
    channel.archive_root(&fixture.root).await.unwrap();
    assert!(retired.load(Ordering::Acquire));
    assert_eq!(fixture.event_count("session.archived.2", &fixture.root), 1);
    assert!(channel.list_roots().await.unwrap().is_empty());
    assert!(channel.get_root(&fixture.root).await.unwrap().is_none());
    assert!(channel.archive_root(&fixture.root).await.is_err());
    assert!(
        channel
            .rename_root(&fixture.root, "Archived")
            .await
            .is_err()
    );
    assert_eq!(fixture.event_count("session.archived.2", &fixture.root), 1);
    assert!(channel.unarchive_root(&child).await.is_err());
    let restored = channel.unarchive_root(&fixture.root).await.unwrap();
    assert_eq!(restored.session.id, fixture.root);
    assert_eq!(
        fixture.event_count("session.unarchived.2", &fixture.root),
        1
    );
    assert_eq!(channel.list_roots().await.unwrap().len(), 1);
    assert_eq!(
        channel
            .unarchive_root(&fixture.root)
            .await
            .unwrap()
            .session
            .id,
        fixture.root
    );
    assert_eq!(
        fixture.event_count("session.unarchived.2", &fixture.root),
        1
    );
    fixture.access.set(false, 1).await.unwrap();
    assert!(channel.unarchive_root(&fixture.root).await.is_err());
    assert_eq!(
        fixture.event_count("session.unarchived.2", &fixture.root),
        1
    );
}

#[compio::test]
async fn remove_deletes_the_whole_family_atomically_and_refuses_foreign_owned_descendants() {
    let fixture = NativeFixture::new().await;
    let child =
        fixture
            .fixture
            .session("ses_native_child", Some("ses_native_root"), 0, false, None);
    let owned = child.clone();
    fixture
        .fixture
        .store
        .submit(move |tx| {
            ycoding_store::session::SequenceTable::put(
                tx,
                &ycoding_store::session::Sequence {
                    aggregate_id: owned.as_lossless().clone(),
                    seq: 0,
                    owner_id: Some("foreign_owner".into()),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let channel = fixture.channel("stream_remove");
    assert!(channel.remove_root(&child).await.is_err());
    assert!(channel.remove_root(&fixture.root).await.is_err());
    assert!(
        fixture
            .backend
            .sessions
            .get(&fixture.root)
            .unwrap()
            .is_some()
    );
    assert!(fixture.backend.sessions.get(&child).unwrap().is_some());
    assert_eq!(fixture.event_count("session.deleted.2", &fixture.root), 0);
    assert_eq!(fixture.event_count("session.deleted.2", &child), 0);
    let released = child.clone();
    fixture
        .fixture
        .store
        .submit(move |tx| {
            ycoding_store::session::SequenceTable::put(
                tx,
                &ycoding_store::session::Sequence {
                    aggregate_id: released.as_lossless().clone(),
                    seq: 0,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    channel.remove_root(&fixture.root).await.unwrap();
    assert!(
        fixture
            .backend
            .sessions
            .get(&fixture.root)
            .unwrap()
            .is_none()
    );
    assert!(fixture.backend.sessions.get(&child).unwrap().is_none());
    assert_eq!(fixture.event_count("session.deleted.2", &fixture.root), 1);
    assert_eq!(fixture.event_count("session.deleted.2", &child), 1);
    assert!(channel.remove_root(&fixture.root).await.is_err());
}

#[compio::test]
async fn native_host_close_notifies_configuration_subscribers() {
    let fixture = NativeFixture::new().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let notified = calls.clone();
    let _subscription = fixture.host.subscribe_configuration(Arc::new(move || {
        notified.fetch_add(1, Ordering::SeqCst);
    }));
    fixture.host.close();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn escalations_reconcile_roots_after_a_snapshot_failure() {
    let fixture = NativeFixture::new().await;
    fixture.form("frm_snapshot_failure");
    fixture
        .backend
        .failing_selections
        .lock()
        .unwrap()
        .insert("ses_native_root".into());
    let channel = fixture.channel("stream_snapshot_retry");
    let (roots, listener) = notified();
    let subscription = channel.subscribe_escalations(listener).await.unwrap();
    assert_eq!(*roots.lock().unwrap(), vec![fixture.root.clone()]);
    fixture.backend.failing_selections.lock().unwrap().clear();
    assert_eq!(channel.pending(&fixture.root).await.unwrap().len(), 1);
    subscription.stop();
}

#[compio::test]
async fn escalations_report_roots_with_pending_decisions_and_only_for_current_authority() {
    struct EscalationProbe {
        roots: Arc<std::sync::Mutex<Vec<session::Id>>>,
        events: async_channel::Receiver<session::Id>,
    }
    impl EscalationProbe {
        fn new() -> (Self, ycoding_core::dots::native::EscalationListener) {
            let roots = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (tx, events) = async_channel::unbounded();
            let sink = roots.clone();
            let listener = Arc::new(move |root: &session::Id| {
                sink.lock().unwrap().push(root.clone());
                let _ = tx.try_send(root.clone());
            });
            (Self { roots, events }, listener)
        }
        fn roots(&self) -> Vec<session::Id> {
            self.roots.lock().unwrap().clone()
        }
        async fn wait_for_len(&self, expected: usize) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while self.roots.lock().unwrap().len() < expected {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .unwrap_or_else(|| {
                        panic!(
                            "timed out waiting for {expected} escalations (got {})",
                            self.roots.lock().unwrap().len()
                        )
                    });
                match ycoding_core::exec::timeout(remaining, self.events.recv()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(_)) => panic!(
                        "escalation listener closed before reaching {expected} (got {})",
                        self.roots.lock().unwrap().len()
                    ),
                    Err(_) => panic!(
                        "timed out waiting for {expected} escalations (got {})",
                        self.roots.lock().unwrap().len()
                    ),
                }
            }
        }
        async fn wait_closed(&self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .expect("timed out waiting for escalation listener teardown");
                match ycoding_core::exec::timeout(remaining, self.events.recv()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(_)) => return,
                    Err(_) => panic!("timed out waiting for escalation listener teardown"),
                }
            }
        }
    }

    let fixture = NativeFixture::new().await;
    let child =
        fixture
            .fixture
            .session("ses_native_child", Some("ses_native_root"), 0, false, None);
    let probe = fixture
        .fixture
        .session("ses_native_probe", None, 0, false, None);
    let channel = fixture.channel("stream_escalation");
    assert_eq!(fixture.backend.active_subscriptions(), 1);
    let (quiet, listener) = EscalationProbe::new();
    let idle = channel.subscribe_escalations(listener).await.unwrap();
    assert_eq!(fixture.backend.active_subscriptions(), 2);
    assert!(quiet.roots().is_empty());
    idle.stop();
    assert_eq!(fixture.backend.active_subscriptions(), 1);
    assert_eq!(fixture.backend.stopped_subscriptions(), 1);
    quiet.wait_closed().await;
    assert!(quiet.roots().is_empty());
    fixture.form("frm_native_escalated");
    let (roots, listener) = EscalationProbe::new();
    let subscription = channel.subscribe_escalations(listener).await.unwrap();
    assert_eq!(fixture.backend.active_subscriptions(), 2);
    assert_eq!(roots.roots(), vec![fixture.root.clone()]);
    fixture.emit("ses_native_root", "session.task.updated.1");
    fixture.emit(
        child.as_lossless().as_str().unwrap(),
        "session.review.decided.1",
    );
    roots.wait_for_len(3).await;
    assert_eq!(
        roots.roots(),
        vec![
            fixture.root.clone(),
            fixture.root.clone(),
            fixture.root.clone(),
        ]
    );
    fixture.emit("ses_native_root", "session.step.started.1");
    fixture.emit("ses_native_missing", "session.task.updated.1");
    fixture.emit(
        probe.as_lossless().as_str().unwrap(),
        "session.task.updated.1",
    );
    roots.wait_for_len(4).await;
    assert_eq!(
        roots.roots(),
        vec![
            fixture.root.clone(),
            fixture.root.clone(),
            fixture.root.clone(),
            probe.clone(),
        ]
    );
    channel.archive_root(&fixture.root).await.unwrap();
    fixture.emit("ses_native_root", "session.task.updated.1");
    fixture.emit(
        probe.as_lossless().as_str().unwrap(),
        "session.task.updated.1",
    );
    roots.wait_for_len(5).await;
    assert_eq!(
        roots.roots(),
        vec![
            fixture.root.clone(),
            fixture.root.clone(),
            fixture.root.clone(),
            probe.clone(),
            probe.clone(),
        ]
    );
    channel.unarchive_root(&fixture.root).await.unwrap();
    fixture.emit("ses_native_root", "session.unarchived.2");
    roots.wait_for_len(6).await;
    assert_eq!(
        roots.roots(),
        vec![
            fixture.root.clone(),
            fixture.root.clone(),
            fixture.root.clone(),
            probe.clone(),
            probe.clone(),
            fixture.root.clone(),
        ]
    );
    subscription.stop();
    assert_eq!(fixture.backend.active_subscriptions(), 1);
    assert_eq!(fixture.backend.stopped_subscriptions(), 2);
    fixture.emit("ses_native_root", "session.task.updated.1");
    roots.wait_closed().await;
    assert_eq!(
        roots.roots(),
        vec![
            fixture.root.clone(),
            fixture.root.clone(),
            fixture.root.clone(),
            probe.clone(),
            probe.clone(),
            fixture.root.clone(),
        ]
    );
    let (after, listener) = EscalationProbe::new();
    let _retained = channel.subscribe_escalations(listener).await.unwrap();
    assert_eq!(fixture.backend.active_subscriptions(), 2);
    let before = after.roots();
    assert_eq!(before, vec![fixture.root.clone()]);
    fixture.access.set(false, 1).await.unwrap();
    assert_eq!(fixture.backend.active_subscriptions(), 1);
    assert_eq!(fixture.backend.stopped_subscriptions(), 3);
    fixture.emit("ses_native_root", "session.task.updated.1");
    after.wait_closed().await;
    assert_eq!(after.roots(), before);
    assert!(
        channel
            .subscribe_escalations(Arc::new(|_| {}))
            .await
            .is_err()
    );
    assert_eq!(fixture.backend.active_subscriptions(), 1);
}

#[cfg(target_os = "linux")]
#[compio::test]
async fn conversation_global_off_parks_until_access_changes() {
    use notify::{EventKindMask, RecursiveMode, Watcher};
    use std::time::{Duration, Instant};
    use ycoding_core::dots::conversation::{Connect, RestDriver, Service};

    let fixture = NativeFixture::new().await;
    fixture.access.set(false, 1).await.unwrap();
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let signal = started.clone();
    let connect: Connect = Arc::new(move |_| {
        signal.wake();
        Box::pin(std::future::pending())
    });
    let rest: RestDriver = Arc::new(|_, _| Box::pin(async { panic!("unexpected REST request") }));
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    // Let the worker read its initial preference and park before observing file opens.
    ycoding_core::exec::yield_now().await;
    let (opened, events) = async_channel::unbounded();
    let mut watcher = notify::RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            opened.try_send(event.unwrap()).unwrap();
        },
        notify::Config::default().with_event_kinds(EventKindMask::ACCESS_OPEN),
    )
    .unwrap();
    watcher
        .watch(&fixture.profile_file, RecursiveMode::NonRecursive)
        .unwrap();
    let idle = ycoding_core::exec::timeout(Duration::from_millis(2300), events.recv()).await;
    let enabled = Instant::now();
    fixture.access.set(true, 2).await.unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(3), started.wait())
        .await
        .unwrap()
        .unwrap();
    eprintln!(
        "global_off_profile_reopened={} enable_to_dial_us={}",
        idle.is_ok(),
        enabled.elapsed().as_micros()
    );
    attachment.release();
    service.close().await.unwrap();
    drop(watcher);
    assert!(
        idle.is_err(),
        "global Off reread the trusted profile without a change"
    );
}
#[compio::test]
async fn signed_dots_can_answer_an_informational_sibling_but_cannot_acquire_the_payment() {
    use ycoding_core::tools::policy::questions::{Admission, spending::SpendingAction};
    use ycoding_schema::question;
    let f = NativeFixture::new().await;
    let channel = f.channel("stream_a");
    let effects = AtomicUsize::new(0);
    let (payment, wait) = f
        .questions
        .request_spending(
            SpendingAction {
                session: f.root.clone(),
                operation: permission::Id::new("per_native_bill").unwrap(),
                payee: "test-payee".into(),
                minor_units: 100,
                currency: "USD".into(),
            },
            Default::default(),
            |_| {
                effects.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();
    let sibling = question::Request {
        session_id: f.root.clone(),
        id: question::Id::decode(&JsonValue::String("que_sibling".into())).unwrap(),
        questions: vec![],
        tool: None,
    };
    let Admission::Pending(ordinary) = f.questions.ask(sibling).unwrap() else {
        panic!("ordinary pending");
    };
    let mut candidates = channel.pending(&f.root).await.unwrap();
    assert_eq!(candidates.len(), 1);
    let handle = candidates.remove(0).handle;
    let answer = BTreeMap::from([("action".into(), vec!["Continue".into()])]);
    channel.settle(&handle, &answer).await.unwrap();
    ordinary.await.unwrap().unwrap();
    assert!(channel.pending(&f.root).await.unwrap().is_empty());
    assert!(channel.settle(&handle, &answer).await.is_err());
    assert_eq!(f.questions.list()[0].id, payment);
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    f.questions
        .settle_for_session(
            &f.root,
            &payment,
            Some(vec![vec!["Approve this payment".into()]]),
        )
        .unwrap();
    wait.await.unwrap();
    assert_eq!(f.receipts().len(), 1);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn conversation_subagent_threads_are_verified_via_parent_ancestry_and_foreign_threads_rejected()
 {
    use compio_ws::tungstenite::Message;
    use std::time::Duration;
    use ycoding_core::dots::{
        access::ConversationErrorCode,
        conversation::{Connect, Operation, RestDriver, Service},
    };
    use ycoding_schema::stringify_json;

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();
    struct SubagentTestSocket {
        incoming: async_channel::Receiver<Message>,
        replies: async_channel::Sender<Message>,
        started: Arc<maitake_sync::WaitQueue>,
        sent_methods: Arc<std::sync::Mutex<Vec<(String, JsonValue)>>>,
        initialized: bool,
    }
    impl ycoding_core::dots::conversation::Socket for SubagentTestSocket {
        fn ready(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn start_send(
            &mut self,
            message: Message,
        ) -> Result<(), ycoding_core::dots::conversation::SocketError> {
            let Ok(text) = message.to_text() else {
                return Ok(());
            };
            let Ok(JsonValue::Object(map)) = parse_json(text) else {
                return Ok(());
            };
            let method = map
                .get(&LosslessString::from("method"))
                .and_then(|value| match value {
                    JsonValue::String(text) => text.as_str(),
                    _ => None,
                });
            let Some(method) = method else {
                return Ok(());
            };
            if method == "initialized" {
                self.initialized = true;
                return Ok(());
            }
            let Some(id) = map.get(&LosslessString::from("id")).cloned() else {
                return Ok(());
            };
            let params = map
                .get(&LosslessString::from("params"))
                .cloned()
                .unwrap_or(JsonValue::Null);
            self.sent_methods
                .lock()
                .unwrap()
                .push((method.to_owned(), params));
            let result = match method {
                "turn/start" => ObjectEncoder::new()
                    .field(
                        "turn",
                        &ObjectEncoder::new().field("id", "turn_sub_1").finish(),
                    )
                    .finish(),
                _ => ObjectEncoder::new().finish(),
            };
            let _ = self.replies.try_send(Message::Text(
                stringify_json(
                    &ObjectEncoder::new()
                        .field("id", &id)
                        .field("result", &result)
                        .finish(),
                )
                .into(),
            ));
            Ok(())
        }
        fn flush(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn next(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Option<Result<Message, ycoding_core::dots::conversation::SocketError>>,
        > {
            if self.initialized {
                self.started.wake();
            }
            Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
        }
    }

    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let sent_methods = Arc::new(std::sync::Mutex::new(Vec::<(String, JsonValue)>::new()));
    let connect: Connect = {
        let started = started.clone();
        let sent_methods = sent_methods.clone();
        Arc::new(move |_| {
            let socket = SubagentTestSocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                replies: sender.clone(),
                started: started.clone(),
                sent_methods: sent_methods.clone(),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = Arc::new(|client, request| {
        Box::pin(async move {
            let (status, body) = match request.url().path() {
                "/backend-api/tbo" => (
                    200,
                    r#"{"items":[{"status":"active","id":"dot_test"}],"cursor":null}"#,
                ),
                "/backend-api/tbo/dot_test/root-thread" => {
                    (200, r#"{"root_thread_id":"thr_root"}"#)
                }
                "/backend-api/tbo/dot_test/threads" => (
                    200,
                    r#"{"items":[{"thread_id":"thr_member"}],"cursor":null}"#,
                ),
                "/v1/threads/thr_sub_direct" => (
                    200,
                    r#"{"thread":{"id":"thr_sub_direct","name":"Worker A","parentThreadId":"thr_member","status":{"type":"idle"}}}"#,
                ),
                "/v2/threads/thr_sub_direct/turns" => (200, r#"{"data":[],"nextCursor":null}"#),
                "/v1/threads/thr_sub_nested" => (
                    200,
                    r#"{"thread":{"id":"thr_sub_nested","name":"Worker B","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_sub_direct","agent_nickname":"Worker B"}}},"status":{"type":"idle"}}}"#,
                ),
                "/v2/threads/thr_sub_nested/turns" => (200, r#"{"data":[],"nextCursor":null}"#),
                "/v1/threads/thr_foreign" => (
                    200,
                    r#"{"thread":{"id":"thr_foreign","name":"Other","parentThreadId":null,"status":{"type":"idle"}}}"#,
                ),
                "/v1/threads/thr_missing" => (404, r#"{"detail":"not found"}"#),
                path => panic!("unexpected REST path {path}"),
            };
            synthetic_rest_response(client, status, body).await
        })
    });
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();

    let direct = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_sub_direct")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        direct,
        parse_json(
            r#"{"thread":{"name":"Worker A","status":"idle","threadID":"thr_sub_direct","kind":"subagent","parentThreadID":"thr_member"},"turns":[]}"#
        )
        .unwrap()
    );

    let nested = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_sub_nested")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        nested,
        parse_json(
            r#"{"thread":{"name":"Worker B","status":"idle","threadID":"thr_sub_nested","kind":"subagent","parentThreadID":"thr_sub_direct"},"turns":[]}"#
        )
        .unwrap()
    );

    let sent = service
        .call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_sub_direct")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Session completed")
                        .field("clientMessageID", "msg_sub_1")
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        sent,
        parse_json(r#"{"admission":"started","turnID":"turn_sub_1"}"#).unwrap()
    );
    assert!(sent_methods.lock().unwrap().iter().any(|(method, params)| {
        method == "turn/start"
            && matches!(params, JsonValue::Object(map)
                if map.get(&LosslessString::from("threadId")) == Some(&JsonValue::String("thr_sub_direct".into()))
                    && map.get(&LosslessString::from("messageThreadId")).is_none()
                    && map.get(&LosslessString::from("sandboxPolicy")).is_none()
                    && map.get(&LosslessString::from("permissions")).is_none()
                    && map.get(&LosslessString::from("approvalPolicy")) == Some(&JsonValue::String("on-request".into()))
                    && map.get(&LosslessString::from("approvalsReviewer")) == Some(&JsonValue::String("auto_review".into())))
    }));

    let foreign = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_foreign")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap_err();
    assert_eq!(foreign.code, ConversationErrorCode::Unavailable);
    assert_eq!(foreign.message, "This thread does not belong to your Dot.");

    let missing = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_missing")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.code, ConversationErrorCode::Unavailable);
    assert_eq!(missing.message, "This thread does not belong to your Dot.");

    service.close().await.unwrap();
}

#[compio::test]
async fn conversation_send_dispatches_turn_start_for_non_aeon_threads_and_uses_approve_for_me() {
    use compio_ws::tungstenite::Message;
    use std::time::Duration;
    use ycoding_core::dots::conversation::{Connect, Operation, RestDriver, Service};
    use ycoding_schema::stringify_json;

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();

    struct DispatchSocket {
        incoming: async_channel::Receiver<Message>,
        replies: async_channel::Sender<Message>,
        started: Arc<maitake_sync::WaitQueue>,
        sent: Arc<std::sync::Mutex<Vec<(String, JsonValue)>>>,
        initialized: bool,
    }
    impl ycoding_core::dots::conversation::Socket for DispatchSocket {
        fn ready(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn start_send(
            &mut self,
            message: Message,
        ) -> Result<(), ycoding_core::dots::conversation::SocketError> {
            let Ok(text) = message.to_text() else {
                return Ok(());
            };
            let Ok(JsonValue::Object(map)) = parse_json(text) else {
                return Ok(());
            };
            let Some(JsonValue::String(method)) = map.get(&LosslessString::from("method")) else {
                return Ok(());
            };
            let Some(method) = method.as_str() else {
                return Ok(());
            };
            if method == "initialized" {
                self.initialized = true;
                return Ok(());
            }
            let Some(id) = map.get(&LosslessString::from("id")).cloned() else {
                return Ok(());
            };
            let params = map
                .get(&LosslessString::from("params"))
                .cloned()
                .unwrap_or(JsonValue::Null);
            self.sent
                .lock()
                .unwrap()
                .push((method.to_owned(), params.clone()));
            let thread_id = match &params {
                JsonValue::Object(fields) => match fields.get(&LosslessString::from("threadId")) {
                    Some(JsonValue::String(text)) => text.as_str().unwrap_or_default(),
                    _ => "",
                },
                _ => "",
            };
            let result = match method {
                "thread/resume" => match thread_id {
                    "thr_aeon_task" => parse_json(
                        r#"{"thread":{"id":"thr_aeon_task","threadSource":"aeon"}}"#,
                    )
                    .unwrap(),
                    "thr_aeon_child" => parse_json(
                        r#"{"thread":{"id":"thr_aeon_child","threadSource":"aeon_child"}}"#,
                    )
                    .unwrap(),
                    "thr_sub_spawn" => parse_json(
                        r#"{"thread":{"id":"thr_sub_spawn","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_aeon_task"}}}}}"#,
                    )
                    .unwrap(),
                    _ => ObjectEncoder::new().finish(),
                },
                "turn/addUserMessage" => ObjectEncoder::new()
                    .field("admissionOutcome", "started")
                    .field(
                        "turn",
                        &ObjectEncoder::new()
                            .field("id", format!("turn_aeon_{thread_id}").as_str())
                            .finish(),
                    )
                    .finish(),
                "turn/start" => ObjectEncoder::new()
                    .field(
                        "turn",
                        &ObjectEncoder::new()
                            .field("id", format!("turn_start_{thread_id}").as_str())
                            .finish(),
                    )
                    .finish(),
                _ => ObjectEncoder::new().finish(),
            };
            let _ = self.replies.try_send(Message::Text(
                stringify_json(
                    &ObjectEncoder::new()
                        .field("id", &id)
                        .field("result", &result)
                        .finish(),
                )
                .into(),
            ));
            Ok(())
        }
        fn flush(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn next(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Option<Result<Message, ycoding_core::dots::conversation::SocketError>>,
        > {
            if self.initialized {
                self.started.wake();
            }
            Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
        }
    }

    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let sent = Arc::new(std::sync::Mutex::new(Vec::<(String, JsonValue)>::new()));
    let connect: Connect = {
        let started = started.clone();
        let sent = sent.clone();
        Arc::new(move |_| {
            let socket = DispatchSocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                replies: sender.clone(),
                started: started.clone(),
                sent: sent.clone(),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = Arc::new(|client, request| {
        Box::pin(async move {
            let (status, body) = match request.url().path() {
                "/backend-api/tbo" => (
                    200,
                    r#"{"items":[{"status":"active","id":"dot_main"}],"cursor":null}"#,
                ),
                "/backend-api/tbo/dot_main/root-thread" => {
                    (200, r#"{"root_thread_id":"thr_root"}"#)
                }
                "/backend-api/tbo/dot_main/threads" => (
                    200,
                    r#"{"items":[{"thread_id":"thr_aeon_task"},{"thread_id":"thr_aeon_child"}],"cursor":null}"#,
                ),
                "/v1/threads/thr_sub_spawn" => (
                    200,
                    r#"{"thread":{"id":"thr_sub_spawn","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_aeon_task"}}},"status":{"type":"idle"}}}"#,
                ),
                path => panic!("unexpected REST path {path}"),
            };
            synthetic_rest_response(client, status, body).await
        })
    });
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();

    let send_message = |thread_id: &str, client_id: &str| {
        service.call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new().field("threadID", thread_id).finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Wake up")
                        .field("clientMessageID", client_id)
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
    };

    let aeon_first = send_message("thr_aeon_task", "msg_aeon_1").await.unwrap();
    assert_eq!(
        aeon_first,
        parse_json(r#"{"admission":"started","turnID":"turn_aeon_thr_aeon_task"}"#).unwrap()
    );
    let aeon_second = send_message("thr_aeon_task", "msg_aeon_2").await.unwrap();
    assert_eq!(
        aeon_second,
        parse_json(r#"{"admission":"started","turnID":"turn_aeon_thr_aeon_task"}"#).unwrap()
    );

    let child_first = send_message("thr_aeon_child", "msg_child_1").await.unwrap();
    assert_eq!(
        child_first,
        parse_json(r#"{"admission":"started","turnID":"turn_start_thr_aeon_child"}"#).unwrap()
    );
    let child_second = send_message("thr_aeon_child", "msg_child_2").await.unwrap();
    assert_eq!(
        child_second,
        parse_json(r#"{"admission":"started","turnID":"turn_start_thr_aeon_child"}"#).unwrap()
    );

    let spawn = send_message("thr_sub_spawn", "msg_spawn_1").await.unwrap();
    assert_eq!(
        spawn,
        parse_json(r#"{"admission":"started","turnID":"turn_start_thr_sub_spawn"}"#).unwrap()
    );

    let recorded = sent.lock().unwrap().clone();
    let assert_approve_for_me = |map: &ycoding_schema::JsonObject| {
        assert_eq!(
            map.get(&LosslessString::from("approvalPolicy")),
            Some(&JsonValue::String("on-request".into()))
        );
        assert_eq!(
            map.get(&LosslessString::from("approvalsReviewer")),
            Some(&JsonValue::String("auto_review".into()))
        );
        assert!(map.get(&LosslessString::from("permissions")).is_none());
        assert!(map.get(&LosslessString::from("sandboxPolicy")).is_none());
    };

    let aeon_calls = recorded
        .iter()
        .filter(|(method, params)| {
            method == "turn/addUserMessage"
                && matches!(params, JsonValue::Object(map) if map.get(&LosslessString::from("threadId")) == Some(&JsonValue::String("thr_aeon_task".into())))
        })
        .collect::<Vec<_>>();
    assert_eq!(aeon_calls.len(), 2);
    for (_, params) in aeon_calls {
        let JsonValue::Object(map) = params else {
            unreachable!()
        };
        assert!(matches!(
            map.get(&LosslessString::from("messageThreadId")),
            Some(JsonValue::String(_))
        ));
        assert_approve_for_me(map);
    }

    for (thread_id, expected_count) in [("thr_aeon_child", 2), ("thr_sub_spawn", 1)] {
        let calls = recorded
            .iter()
            .filter(|(method, params)| {
                method == "turn/start"
                    && matches!(params, JsonValue::Object(map) if map.get(&LosslessString::from("threadId")) == Some(&JsonValue::String(thread_id.into())))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            calls.len(),
            expected_count,
            "expected turn/start for {thread_id}"
        );
        for (_, params) in calls {
            let JsonValue::Object(map) = params else {
                unreachable!()
            };
            assert!(map.get(&LosslessString::from("messageThreadId")).is_none());
            assert_approve_for_me(map);
        }
    }

    service.close().await.unwrap();
}

#[compio::test]
async fn conversation_multi_dot_supports_secondary_dot_threads_and_rejects_foreign_or_archived() {
    use compio_ws::tungstenite::Message;
    use std::time::Duration;
    use ycoding_core::dots::{
        access::ConversationErrorCode,
        conversation::{Connect, Operation, RestDriver, Service},
    };
    use ycoding_schema::stringify_json;

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();

    struct MultiDotSocket {
        incoming: async_channel::Receiver<Message>,
        replies: async_channel::Sender<Message>,
        started: Arc<maitake_sync::WaitQueue>,
        sent: Arc<std::sync::Mutex<Vec<(String, JsonValue)>>>,
        initialized: bool,
    }
    impl ycoding_core::dots::conversation::Socket for MultiDotSocket {
        fn ready(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn start_send(
            &mut self,
            message: Message,
        ) -> Result<(), ycoding_core::dots::conversation::SocketError> {
            let Ok(text) = message.to_text() else {
                return Ok(());
            };
            let Ok(JsonValue::Object(map)) = parse_json(text) else {
                return Ok(());
            };
            let Some(JsonValue::String(method)) = map.get(&LosslessString::from("method")) else {
                return Ok(());
            };
            let Some(method) = method.as_str() else {
                return Ok(());
            };
            if method == "initialized" {
                self.initialized = true;
                return Ok(());
            }
            let Some(id) = map.get(&LosslessString::from("id")).cloned() else {
                return Ok(());
            };
            let params = map
                .get(&LosslessString::from("params"))
                .cloned()
                .unwrap_or(JsonValue::Null);
            self.sent
                .lock()
                .unwrap()
                .push((method.to_owned(), params.clone()));
            let thread_id = match &params {
                JsonValue::Object(fields) => match fields.get(&LosslessString::from("threadId")) {
                    Some(JsonValue::String(text)) => text.as_str().unwrap_or_default(),
                    _ => "",
                },
                _ => "",
            };
            let result = match method {
                "thread/resume" => match thread_id {
                    "thr_work_task" => parse_json(
                        r#"{"thread":{"id":"thr_work_task","threadSource":"aeon"}}"#,
                    )
                    .unwrap(),
                    "thr_work_sub" => parse_json(
                        r#"{"thread":{"id":"thr_work_sub","parentThreadId":"thr_work_task","threadSource":"aeon_child"}}"#,
                    )
                    .unwrap(),
                    _ => ObjectEncoder::new().finish(),
                },
                "turn/addUserMessage" => ObjectEncoder::new()
                    .field("admissionOutcome", "started")
                    .field(
                        "turn",
                        &ObjectEncoder::new().field("id", "turn_work_task_1").finish(),
                    )
                    .finish(),
                "turn/start" => ObjectEncoder::new()
                    .field(
                        "turn",
                        &ObjectEncoder::new().field("id", "turn_work_sub_1").finish(),
                    )
                    .finish(),
                _ => ObjectEncoder::new().finish(),
            };
            let _ = self.replies.try_send(Message::Text(
                stringify_json(
                    &ObjectEncoder::new()
                        .field("id", &id)
                        .field("result", &result)
                        .finish(),
                )
                .into(),
            ));
            Ok(())
        }
        fn flush(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn next(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Option<Result<Message, ycoding_core::dots::conversation::SocketError>>,
        > {
            if self.initialized {
                self.started.wake();
            }
            Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
        }
    }

    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let sent = Arc::new(std::sync::Mutex::new(Vec::<(String, JsonValue)>::new()));
    let rest_paths = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let connect: Connect = {
        let started = started.clone();
        let sent = sent.clone();
        Arc::new(move |_| {
            let socket = MultiDotSocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                replies: sender.clone(),
                started: started.clone(),
                sent: sent.clone(),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = {
        let rest_paths = rest_paths.clone();
        Arc::new(move |client, request| {
            let rest_paths = rest_paths.clone();
            Box::pin(async move {
                let path = request.url().path().to_owned();
                rest_paths.lock().unwrap().push(path.clone());
                let (status, body) = match path.as_str() {
                    "/backend-api/tbo" => (
                        200,
                        r#"{"items":[{"status":"active","id":"dot_v"},{"status":"active","id":"dot_work"},{"status":"archived","id":"dot_archived"}],"cursor":null}"#,
                    ),
                    "/backend-api/tbo/primary" => (200, r#"{"profile":{"id":"dot_v"}}"#),
                    "/backend-api/tbo/dot_v/root-thread" => {
                        (200, r#"{"root_thread_id":"thr_v_root"}"#)
                    }
                    "/backend-api/tbo/dot_v/threads" => (
                        200,
                        r#"{"items":[{"thread_id":"thr_v_task"}],"cursor":null}"#,
                    ),
                    "/backend-api/tbo/dot_v" => (
                        200,
                        r#"{"id":"dot_v","scope":"personal","messaging_room_id":"room_v","is_paused":false}"#,
                    ),
                    "/backend-api/messaging/rooms/room_v/messages" => (200, r#"{"id":"msg_v_1"}"#),
                    "/backend-api/tbo/dot_work/root-thread" => {
                        (200, r#"{"root_thread_id":"thr_work_root"}"#)
                    }
                    "/backend-api/tbo/dot_work/threads" => (
                        200,
                        r#"{"items":[{"thread_id":"thr_work_task"}],"cursor":null}"#,
                    ),
                    "/backend-api/tbo/dot_work" => (
                        200,
                        r#"{"id":"dot_work","scope":"personal","messaging_room_id":"room_work","is_paused":false}"#,
                    ),
                    "/backend-api/messaging/rooms/room_work/messages" => {
                        (200, r#"{"id":"msg_work_1"}"#)
                    }
                    "/v1/threads/thr_work_root" => (
                        200,
                        r#"{"thread":{"id":"thr_work_root","name":"Work","status":{"type":"idle"}}}"#,
                    ),
                    "/v2/threads/thr_work_root/turns" => (200, r#"{"data":[],"nextCursor":null}"#),
                    "/v1/threads/thr_work_task" => (
                        200,
                        r#"{"thread":{"id":"thr_work_task","name":"Work Task","status":{"type":"idle"}}}"#,
                    ),
                    "/v2/threads/thr_work_task/turns" => (200, r#"{"data":[],"nextCursor":null}"#),
                    "/v1/threads/thr_work_sub" => (
                        200,
                        r#"{"thread":{"id":"thr_work_sub","name":"Work Sub","parentThreadId":"thr_work_task","status":{"type":"idle"}}}"#,
                    ),
                    "/v2/threads/thr_work_sub/turns" => (200, r#"{"data":[],"nextCursor":null}"#),
                    "/v1/threads/thr_archived_root" => (
                        200,
                        r#"{"thread":{"id":"thr_archived_root","name":"Old","parentThreadId":null,"status":{"type":"idle"}}}"#,
                    ),
                    "/v1/threads/thr_foreign" => (
                        200,
                        r#"{"thread":{"id":"thr_foreign","name":"Foreign","parentThreadId":null,"status":{"type":"idle"}}}"#,
                    ),
                    other => panic!("unexpected REST path {other}"),
                };
                synthetic_rest_response(client, status, body).await
            })
        })
    };
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();

    let work_root_read = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_work_root")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        work_root_read,
        parse_json(
            r#"{"thread":{"name":"Work","status":"idle","threadID":"thr_work_root","kind":"root"},"turns":[]}"#
        )
        .unwrap()
    );

    let work_root_send = service
        .call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_work_root")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Hello Work")
                        .field("clientMessageID", "msg_work_root_1")
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        work_root_send,
        parse_json(r#"{"admission":"started"}"#).unwrap()
    );
    assert!(
        rest_paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/backend-api/messaging/rooms/room_work/messages")
    );
    assert!(
        !rest_paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/backend-api/messaging/rooms/room_v/messages")
    );

    let work_task_send = service
        .call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_work_task")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Task wake")
                        .field("clientMessageID", "msg_work_task_1")
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        work_task_send,
        parse_json(r#"{"admission":"started","turnID":"turn_work_task_1"}"#).unwrap()
    );

    let work_sub_read = service
        .call(
            Operation::Read,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_work_sub")
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().finish())
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        work_sub_read,
        parse_json(
            r#"{"thread":{"name":"Work Sub","status":"idle","threadID":"thr_work_sub","kind":"subagent","parentThreadID":"thr_work_task"},"turns":[]}"#
        )
        .unwrap()
    );

    let work_sub_send = service
        .call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_work_sub")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Subagent wake")
                        .field("clientMessageID", "msg_work_sub_1")
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        work_sub_send,
        parse_json(r#"{"admission":"started","turnID":"turn_work_sub_1"}"#).unwrap()
    );

    assert!(sent.lock().unwrap().iter().any(|(method, params)| {
        method == "turn/start"
            && matches!(params, JsonValue::Object(map)
                if map.get(&LosslessString::from("threadId")) == Some(&JsonValue::String("thr_work_sub".into()))
                    && map.get(&LosslessString::from("messageThreadId")).is_none()
                    && map.get(&LosslessString::from("permissions")).is_none()
                    && map.get(&LosslessString::from("approvalPolicy")) == Some(&JsonValue::String("on-request".into()))
                    && map.get(&LosslessString::from("approvalsReviewer")) == Some(&JsonValue::String("auto_review".into())))
    }));

    for rejected_thread in ["thr_archived_root", "thr_foreign"] {
        let error = service
            .call(
                Operation::Read,
                ObjectEncoder::new()
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("threadID", rejected_thread)
                            .finish(),
                    )
                    .field("query", &ObjectEncoder::new().finish())
                    .finish(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ConversationErrorCode::Unavailable);
        assert_eq!(error.message, "This thread does not belong to your Dot.");
    }

    rest_paths.lock().unwrap().clear();
    let v_root_send = service
        .call(
            Operation::Send,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", "thr_v_root")
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", "Hello V")
                        .field("clientMessageID", "msg_v_root_1")
                        .field("mode", "send")
                        .finish(),
                )
                .finish(),
        )
        .await
        .unwrap();
    assert_eq!(
        v_root_send,
        parse_json(r#"{"admission":"started"}"#).unwrap()
    );
    assert!(
        rest_paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/backend-api/messaging/rooms/room_v/messages")
    );
    assert!(
        !rest_paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.contains("dot_work"))
    );

    service.close().await.unwrap();
}

#[compio::test]
async fn conversation_verify_checks_durable_reachability_and_broadcasts_turn_idle() {
    use compio_ws::tungstenite::Message;
    use std::time::Duration;
    use ycoding_core::dots::{
        access::ConversationErrorCode,
        conversation::{Connect, Operation, RestDriver, Service},
    };
    use ycoding_schema::stringify_json;

    let fixture = NativeFixture::new().await;
    let attachment = fixture
        .access
        .attach_transport(Arc::new(ConversationTransport))
        .unwrap();

    struct VerifySocket {
        incoming: async_channel::Receiver<Message>,
        replies: async_channel::Sender<Message>,
        started: Arc<maitake_sync::WaitQueue>,
        resumed: Arc<std::sync::Mutex<Vec<String>>>,
        initialized: bool,
    }
    impl ycoding_core::dots::conversation::Socket for VerifySocket {
        fn ready(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn start_send(
            &mut self,
            message: Message,
        ) -> Result<(), ycoding_core::dots::conversation::SocketError> {
            let Ok(text) = message.to_text() else {
                return Ok(());
            };
            let Ok(JsonValue::Object(map)) = parse_json(text) else {
                return Ok(());
            };
            let Some(JsonValue::String(method)) = map.get(&LosslessString::from("method")) else {
                return Ok(());
            };
            let Some(method) = method.as_str() else {
                return Ok(());
            };
            if method == "initialized" {
                self.initialized = true;
                return Ok(());
            }
            let Some(id) = map.get(&LosslessString::from("id")).cloned() else {
                return Ok(());
            };
            let params = map
                .get(&LosslessString::from("params"))
                .cloned()
                .unwrap_or(JsonValue::Null);
            let thread_id = match &params {
                JsonValue::Object(fields) => match fields.get(&LosslessString::from("threadId")) {
                    Some(JsonValue::String(text)) => text.as_str().unwrap_or_default().to_owned(),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            let response = match method {
                "thread/resume" => {
                    self.resumed.lock().unwrap().push(thread_id.clone());
                    match thread_id.as_str() {
                        "thr_sub_missing" => ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "error",
                                &ObjectEncoder::new()
                                    .field("code", &-32600.0)
                                    .field("message", "thread not found")
                                    .finish(),
                            )
                            .finish(),
                        "thr_archived_task" => ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "error",
                                &ObjectEncoder::new()
                                    .field("code", &-32600.0)
                                    .field("message", "thread is archived")
                                    .field(
                                        "data",
                                        &ObjectEncoder::new()
                                            .field("errorType", "thread_archived")
                                            .finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                        _ => ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "result",
                                &ObjectEncoder::new()
                                    .field(
                                        "thread",
                                        &ObjectEncoder::new()
                                            .field("id", thread_id.as_str())
                                            .finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    }
                }
                _ => ObjectEncoder::new()
                    .field("id", &id)
                    .field("result", &ObjectEncoder::new().finish())
                    .finish(),
            };
            let _ = self
                .replies
                .try_send(Message::Text(stringify_json(&response).into()));
            Ok(())
        }
        fn flush(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Result<(), ycoding_core::dots::conversation::SocketError>,
        > {
            Box::pin(async { Ok(()) })
        }
        fn next(
            &mut self,
        ) -> ycoding_core::dots::conversation::SocketFuture<
            '_,
            Option<Result<Message, ycoding_core::dots::conversation::SocketError>>,
        > {
            if self.initialized {
                self.started.wake();
            }
            Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
        }
    }

    let (sender, receiver) = async_channel::unbounded();
    let socket = Arc::new(std::sync::Mutex::new(Some(receiver)));
    let started = Arc::new(maitake_sync::WaitQueue::new());
    let resumed = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let connect: Connect = {
        let sender = sender.clone();
        let started = started.clone();
        let resumed = resumed.clone();
        Arc::new(move |_| {
            let socket = VerifySocket {
                incoming: socket.lock().unwrap().take().unwrap(),
                replies: sender.clone(),
                started: started.clone(),
                resumed: resumed.clone(),
                initialized: false,
            };
            Box::pin(async move {
                Ok(Box::new(socket) as Box<dyn ycoding_core::dots::conversation::Socket>)
            })
        })
    };
    let rest: RestDriver = Arc::new(|client, request| {
        Box::pin(async move {
            let (status, body) = match request.url().path() {
                "/backend-api/tbo" => (
                    200,
                    r#"{"items":[{"status":"active","id":"dot_verify"}],"cursor":null}"#,
                ),
                "/backend-api/tbo/dot_verify/root-thread" => {
                    (200, r#"{"root_thread_id":"thr_verify_root"}"#)
                }
                "/backend-api/tbo/dot_verify/threads" => (
                    200,
                    r#"{"items":[{"thread_id":"thr_verify_task"},{"thread_id":"thr_archived_task"}],"cursor":null}"#,
                ),
                "/v1/threads/thr_sub_missing" => (
                    200,
                    r#"{"thread":{"id":"thr_sub_missing","parentThreadId":"thr_verify_task","status":{"type":"idle"}}}"#,
                ),
                path => panic!("unexpected REST path {path}"),
            };
            synthetic_rest_response(client, status, body).await
        })
    });
    let service = Service::start(
        fixture.host.clone(),
        &attachment,
        connect,
        rest,
        see::sync::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started.wait())
        .await
        .unwrap()
        .unwrap();

    let verify = |thread_id: &str| {
        service.call(
            Operation::Verify,
            ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new().field("threadID", thread_id).finish(),
                )
                .finish(),
        )
    };

    assert_eq!(
        verify("thr_verify_root").await.unwrap(),
        parse_json(r#"{"deliverable":true,"transport":"room","threadID":"thr_verify_root"}"#)
            .unwrap()
    );
    assert!(resumed.lock().unwrap().is_empty());

    assert_eq!(
        verify("thr_verify_task").await.unwrap(),
        parse_json(r#"{"deliverable":true,"transport":"durable","threadID":"thr_verify_task"}"#)
            .unwrap()
    );
    assert_eq!(
        verify("thr_archived_task").await.unwrap(),
        parse_json(r#"{"deliverable":true,"transport":"durable","threadID":"thr_archived_task"}"#)
            .unwrap()
    );

    let missing = verify("thr_sub_missing").await.unwrap_err();
    assert_eq!(missing.code, ConversationErrorCode::Unavailable);
    assert_eq!(
        missing
            .rejection
            .as_deref()
            .and_then(|rejection| rejection.message.as_ref())
            .and_then(|msg| msg.0.as_str()),
        Some("thread not found")
    );

    let mut idle_rx = service.subscribe_turn_idle();
    let _ = sender.try_send(Message::Text(
        stringify_json(
            &ObjectEncoder::new()
                .field("method", "turn/completed")
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadId", "thr_verify_task")
                        .finish(),
                )
                .finish(),
        )
        .into(),
    ));
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(2), idle_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "thr_verify_task"
    );

    let _ = sender.try_send(Message::Text(
        stringify_json(
            &ObjectEncoder::new()
                .field("method", "thread/status/changed")
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadId", "thr_archived_task")
                        .field(
                            "status",
                            &ObjectEncoder::new().field("type", "idle").finish(),
                        )
                        .finish(),
                )
                .finish(),
        )
        .into(),
    ));
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(2), idle_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "thr_archived_task"
    );

    service.close().await.unwrap();
}
