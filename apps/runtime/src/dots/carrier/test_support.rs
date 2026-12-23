use crate::locations::{LocationServices, Locations};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use ycoding_core::{
    dots::{Admission, DecisionServices, Decisions, access, native},
    process::guardrails::{Guardrails, Limits, Settings},
    resources::{config, credential},
    session::{orchestration, pending, review, run_coordinator, store::Service},
    tools::policy::{forms::Forms, questions::Questions},
    ycoding_schema::{self, location, model, parse_json, session},
    ycoding_store,
};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../core/tests/policy_fixture.rs"
));

struct Execution;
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
        Box::pin(async { Err(review::DeliveryError::Conflict("outside fixture".into())) })
    }
    fn resolve_recovery<'a>(&'a self, _: review::RecoveryResolution) -> review::DeliveryFuture<'a> {
        Box::pin(async { Err(review::DeliveryError::Conflict("outside fixture".into())) })
    }
}

struct Backend {
    sessions: Service,
    client: ycoding_store::Client,
    decisions: Arc<Decisions>,
    subscriptions: Arc<AtomicUsize>,
}
struct Removal(Vec<session::Id>);
impl native::RemovalLease for Removal {
    fn members(&self) -> &[session::Id] {
        &self.0
    }
    fn is_current(&self) -> bool {
        true
    }
}

impl native::Backend for Backend {
    fn decisions(&self, _: session::Info) -> native::NativeFuture<'_, Arc<Decisions>> {
        let decisions = self.decisions.clone();
        Box::pin(async move { Ok(decisions) })
    }
    fn selected_model(
        &self,
        session: session::Info,
    ) -> native::NativeFuture<'_, Option<model::Ref>> {
        Box::pin(async move { Ok(session.model) })
    }
    fn models(&self, _: location::Ref) -> native::NativeFuture<'_, Vec<native::Model>> {
        Box::pin(async {
            Ok(vec![native::Model {
                id: "model-fixture".into(),
                provider_id: "provider-fixture".into(),
                name: None,
                profile: None,
                active: None,
                variants: Some(Vec::new()),
                is_default: None,
            }])
        })
    }
    fn validate_model(
        &self,
        location: location::Ref,
        model: model::Ref,
    ) -> native::NativeFuture<'_, model::Ref> {
        Box::pin(async move {
            if self.models(location).await?.iter().any(|candidate| {
                model.id.as_str() == Some(candidate.id.as_str())
                    && model.provider_id.0.as_str() == Some(candidate.provider_id.as_str())
                    && model.profile.is_none()
                    && model.variant.is_none()
            }) {
                Ok(model)
            } else {
                Err(access::Error::Unavailable)
            }
        })
    }
    fn switch_model(
        &self,
        session: session::Info,
        model: model::Ref,
        admission: Admission,
    ) -> native::NativeFuture<'_, ()> {
        Box::pin(async move {
            let model = self.validate_model(session.location, model).await?;
            self.client
                .submit(move |tx| {
                    admission.validate_in(tx, Some(&session.id))?;
                    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                        session.id.as_lossless(),
                    )]);
                    let mut row = tx
                        .get::<ycoding_store::session::SessionTable>(&key)?
                        .ok_or(ycoding_store::Error::Rejected(
                            "fixture session unavailable",
                        ))?;
                    row.model = Some(ycoding_store::session::Document::from_domain(&model)?);
                    tx.put::<ycoding_store::session::SessionTable>(&row)
                })
                .map_err(|_| access::Error::Unavailable)?
                .await
                .map_err(|_| access::Error::Unavailable)
        })
    }
    fn retire_root(
        &self,
        root: session::Id,
        admission: Admission,
    ) -> native::NativeFuture<'_, Box<dyn native::RemovalLease>> {
        Box::pin(async move {
            admission
                .validate(&self.sessions, Some(&root))
                .await
                .map_err(|_| access::Error::Unavailable)?;
            let members =
                crate::handlers::removal_family(&self.client, &self.sessions, &root, false)
                    .await
                    .map_err(|_| access::Error::Unavailable)?;
            Ok(Box::new(Removal(members)) as Box<dyn native::RemovalLease>)
        })
    }
    fn skills(&self, _: session::Info) -> native::NativeFuture<'_, Vec<native::Skill>> {
        Box::pin(async {
            Ok(vec![native::Skill {
                id: "skill-fixture".into(),
                name: None,
            }])
        })
    }
    fn active(&self, _: &session::Id) -> bool {
        false
    }
    fn prompt(
        &self,
        request: pending::Request,
        admission: Admission,
    ) -> native::NativeFuture<'_, ()> {
        Box::pin(async move {
            admission
                .admit_input(&self.sessions, request)
                .await
                .map_err(|_| access::Error::Unavailable)?;
            Ok(())
        })
    }
    fn interrupt(&self, _: session::Id) -> native::NativeFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn subscribe(
        &self,
        _: native::Listener,
        _: native::Retirement,
    ) -> Result<native::Subscription, access::Error> {
        let count = self.subscriptions.clone();
        count.fetch_add(1, Ordering::SeqCst);
        Ok(native::Subscription::new(move || {
            count.fetch_sub(1, Ordering::SeqCst);
        }))
    }
}

pub(super) struct HostFixture {
    pub host: native::Host,
    pub access: access::Access,
    pub root: session::Id,
    credentials: credential::Service,
    subscriptions: Arc<AtomicUsize>,
    directory: PathBuf,
    client: ycoding_store::Client,
    _fixture: Option<Fixture>,
}
impl HostFixture {
    pub async fn new() -> Self {
        let fixture = Fixture::default();
        let client = fixture.store.client();
        let root = fixture.session("ses_carrier_root", None, 0, false, None);
        fixture.session(
            "ses_carrier_child",
            Some("ses_carrier_root"),
            0,
            false,
            None,
        );
        let permissions = fixture.permissions();
        let guardrails = Guardrails::new(
            fixture.authority(),
            Settings {
                workdir: "/workspace/project".into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            fixture.publisher(),
        );
        let sessions = Service::new(client.clone());
        let decisions = Decisions::new(DecisionServices {
            forms: Forms::new(fixture.authority(), fixture.publisher()),
            permissions,
            questions: Questions::new(fixture.authority(), fixture.publisher()),
            guardrails,
            reviews: review::Service::new(sessions.clone(), Arc::new(Execution)),
            orchestration: orchestration::Service::new(sessions, Arc::new(Execution)),
            lease: Arc::new(()),
            is_current: Arc::new(|| true),
        });
        Self::build(client, root, decisions, Some(fixture)).await
    }

    pub async fn with_location(
        locations: &Locations,
        root: session::Id,
        held: Arc<LocationServices>,
    ) -> Self {
        let client = locations.client().clone();
        let sessions = Service::new(client.clone());
        let lease = held.clone();
        let locations = locations.downgrade();
        let decisions = Decisions::new(DecisionServices {
            forms: held.forms.clone(),
            permissions: held.permissions.clone(),
            questions: held.questions.clone(),
            guardrails: held.guardrails.clone(),
            reviews: review::Service::new(sessions.clone(), Arc::new(Execution)),
            orchestration: orchestration::Service::new(sessions, Arc::new(Execution)),
            lease: held,
            is_current: Arc::new(move || {
                locations
                    .upgrade()
                    .is_some_and(|locations| locations.is_current(&lease))
            }),
        });
        Self::build(client, root, decisions, None).await
    }

    async fn build(
        client: ycoding_store::Client,
        root: session::Id,
        decisions: Decisions,
        fixture: Option<Fixture>,
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "ycoding-dots-carrier-{}-{}",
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
        std::fs::write(
            roots.config.join("ycoding.json"),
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
        let credentials = credential::Service::new(client.clone());
        credentials.create("credential_selected".into(), "openai".into(), Some("selected".into()), ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap(), 1).await.unwrap();
        let status_global = global.clone();
        let status_credentials = credentials.clone();
        let access = access::Access::new(
            client.clone(),
            Arc::new(move || native::configuration_status(&status_global, &status_credentials)),
        );
        access.set(true, 0).await.unwrap();
        let sessions = Service::new(client.clone());
        let resolver_credentials = credentials.clone();
        let subscriptions = Arc::new(AtomicUsize::new(0));
        let host = native::Host::new(native::Options {
            access: access.clone(),
            global,
            credentials: credentials.clone(),
            sessions: sessions.clone(),
            client: client.clone(),
            backend: Arc::new(Backend {
                sessions,
                client: client.clone(),
                decisions: Arc::new(decisions),
                subscriptions: subscriptions.clone(),
            }),
            credential: Arc::new(move |profile, _| {
                let credentials = resolver_credentials.clone();
                Box::pin(async move {
                    let binding = credentials
                        .bind("openai".into(), "openai".into(), profile.as_str().into())
                        .map_err(|_| access::Error::Unavailable)?;
                    let selected = credentials
                        .resolve_binding(&binding)
                        .map_err(|_| access::Error::Unavailable)?;
                    let ycoding_schema::credential::Value::OAuth(value) = selected
                        .secret()
                        .domain()
                        .map_err(|_| access::Error::Unavailable)?
                    else {
                        return Err(access::Error::Unavailable);
                    };
                    let account_id = value
                        .metadata
                        .as_ref()
                        .and_then(|metadata| metadata.get(&"accountID".into()))
                        .and_then(|value| {
                            if let ycoding_schema::JsonValue::String(value) = value {
                                value.as_str()
                            } else {
                                None
                            }
                        })
                        .ok_or(access::Error::Unavailable)?
                        .to_owned();
                    Ok(Some(native::ResolvedCredential {
                        profile,
                        credential_id: "credential_selected".into(),
                        account_id,
                        account_generation: selected.account_generation(),
                        access_token: value
                            .access
                            .to_utf8()
                            .map_err(|_| access::Error::Unavailable)?,
                    }))
                })
            }),
        })
        .unwrap();
        Self {
            host,
            access,
            root,
            credentials,
            subscriptions,
            directory,
            client,
            _fixture: fixture,
        }
    }
    pub async fn grant_scope(&self) -> native::Configuration {
        let shown = self.access.status().await.unwrap();
        self.host
            .grant_scoped(
                shown.access.revision,
                "selected",
                shown
                    .configuration
                    .consent_binding
                    .unwrap()
                    .as_str()
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn replace_account(&self) {
        self.credentials.update("credential_selected".into(), None, Some(ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"replacement-access","refresh":"replacement-refresh","expires":9007199254740000,"metadata":{"accountID":"replacement-account"}}"#).unwrap()).unwrap()), 2).await.unwrap();
    }
    pub fn state_path(&self) -> PathBuf {
        self.directory.join("carrier-state.json")
    }
    pub fn subscriptions(&self) -> usize {
        self.subscriptions.load(Ordering::SeqCst)
    }
    pub fn admission_counts(&self) -> (usize, usize) {
        let pending = Service::new(self.client.clone())
            .pending_list(&self.root)
            .unwrap()
            .len();
        let events = self
            .client
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                100,
            )
            .unwrap();
        let admitted = events
            .iter()
            .filter(|event| {
                event.type_.as_str() == Some("session.input.admitted.1")
                    && event.aggregate_id.as_str() == self.root.as_lossless().as_str()
            })
            .count();
        (pending, admitted)
    }
}
impl Drop for HostFixture {
    fn drop(&mut self) {
        self.host.close();
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[compio::test]
async fn consent_rotates_legacy_access_and_rejects_a_same_profile_account_change() {
    let fixture = HostFixture::new().await;
    let initial = fixture.access.status().await.unwrap();
    let legacy = fixture.host.configuration().unwrap();
    assert!(!fixture.host.is_scoped(&legacy).unwrap());
    let displayed = initial.configuration.consent_binding.unwrap();
    let selected = fixture
        .host
        .grant_scoped(
            initial.access.revision,
            "selected",
            displayed.as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(fixture.host.is_scoped(&selected).unwrap());
    assert_eq!(
        fixture.access.get().unwrap().revision,
        initial.access.revision + 1
    );
    assert!(matches!(
        fixture.host.is_scoped(&legacy),
        Err(access::Error::Conflict)
    ));

    let disabled = fixture
        .access
        .set(false, initial.access.revision + 1)
        .await
        .unwrap();
    fixture.replace_account().await;
    assert!(matches!(
        fixture
            .host
            .grant_scoped(disabled.revision, "selected", displayed.as_str().unwrap())
            .await,
        Err(access::Error::Conflict)
    ));
    assert_eq!(fixture.access.get().unwrap(), disabled);
    let refreshed = fixture
        .access
        .status()
        .await
        .unwrap()
        .configuration
        .consent_binding
        .unwrap();
    assert_ne!(displayed, refreshed);
    let replacement = fixture
        .host
        .grant_scoped(disabled.revision, "selected", refreshed.as_str().unwrap())
        .await
        .unwrap();
    assert!(fixture.host.is_scoped(&replacement).unwrap());
    assert!(matches!(
        fixture.host.is_scoped(&selected),
        Err(access::Error::Conflict)
    ));
}

pub(super) type TestSocket = super::SendSocket;
pub(super) type TestDial = Arc<dyn Fn() -> native::NativeFuture<'static, TestSocket> + Send + Sync>;

pub(super) fn dial() -> (TestDial, async_channel::Receiver<TestSocket>) {
    let (send, receive) = async_channel::unbounded();
    let connect = Arc::new(move || {
        let send = send.clone();
        Box::pin(async move {
            let task = compio::runtime::spawn(async move {
                use compio::net::{TcpListener, TcpStream};
                use compio_ws::{WebSocketStream, tungstenite::protocol::Role};
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|_| access::Error::Unavailable)?;
                let addr = listener
                    .local_addr()
                    .map_err(|_| access::Error::Unavailable)?;
                let (client_stream, accepted) =
                    futures_util::join!(TcpStream::connect(addr), listener.accept());
                let client_stream = client_stream.map_err(|_| access::Error::Unavailable)?;
                let (peer_stream, _) = accepted.map_err(|_| access::Error::Unavailable)?;
                let (client_ws, peer_ws) = futures_util::join!(
                    WebSocketStream::from_raw_socket(client_stream, Role::Client, None),
                    WebSocketStream::from_raw_socket(peer_stream, Role::Server, None),
                );
                let client = super::SendSocket::spawn(client_ws);
                let peer = super::SendSocket::spawn(peer_ws);
                Ok::<_, access::Error>((client, peer))
            });
            let (client, peer) = task.await.map_err(|_| access::Error::Unavailable)??;
            send.try_send(peer)
                .map_err(|_| access::Error::Unavailable)?;
            Ok(client)
        }) as native::NativeFuture<'static, TestSocket>
    });
    (connect, receive)
}

#[derive(Clone)]
pub(super) struct TestClock {
    now: see::sync::Sender<u64>,
    armed: async_channel::Sender<u64>,
}
pub(super) const WALL_BASE: u64 = 1_793_440_800_000;

impl TestClock {
    pub fn now(&self) -> u64 {
        *self.now.borrow()
    }
    pub fn wall(&self) -> u64 {
        WALL_BASE + self.now()
    }
    pub fn advance_to(&self, now: u64) {
        let _ = self.now.send_replace(now);
    }
    pub async fn sleep_until(&self, deadline: u64) {
        let mut now = self.now.subscribe();
        let _ = self.armed.try_send(deadline);
        while *now.borrow_and_update() < deadline {
            now.changed().await.unwrap();
        }
    }
}
pub(super) fn clock() -> (TestClock, async_channel::Receiver<u64>) {
    let (now, _) = see::sync::channel(0);
    let (armed, receive) = async_channel::unbounded();
    (TestClock { now, armed }, receive)
}
