use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use ycoding_core::resources::{
    auth::integration::{Authorization, Managed, OAuthImplementation, Profile, Registry},
    credential::Service,
};
use ycoding_schema::{
    DomainEncode, LosslessString, credential, integration, integration_id::IntegrationMethodId,
    schema::NonNegativeInt,
};
use ycoding_store::{Catalog, Metadata, Options, Store, resources};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}
fn secret(source: &str) -> resources::Secret {
    resources::Secret::new(
        credential::Value::OAuth(credential::OAuth {
            method_id: IntegrationMethodId::new("fixture").unwrap(),
            access: source.into(),
            refresh: "".into(),
            expires: NonNegativeInt::new(9_007_199_254_740_991).unwrap(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap()
}

struct Fixture {
    store: Store,
    service: Service,
    registry: Registry,
    seen: Arc<Mutex<Vec<Profile>>>,
    sources: Arc<Mutex<VecDeque<String>>>,
    discarded: Arc<Mutex<Vec<String>>>,
    _registration: ycoding_core::resources::auth::integration::Registration,
}
fn fixture() -> Fixture {
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([8; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    let registry = Registry::new(service.clone(), BTreeMap::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sources = Arc::new(Mutex::new(VecDeque::new()));
    let discarded = Arc::new(Mutex::new(Vec::new()));
    let registration = registry
        .transform({
            let seen = seen.clone();
            let sources = sources.clone();
            let discarded = discarded.clone();
            move |draft| {
                let seen = seen.clone();
                let sources = sources.clone();
                let discarded = discarded.clone();
                draft.oauth(OAuthImplementation {
                    integration: "fixture".into(),
                    method: integration::OAuthMethod {
                        id: IntegrationMethodId::new("fixture").unwrap(),
                        label: "Fixture".into(),
                        prompts: None,
                        remote: Some(true),
                    },
                    authorize: Arc::new(move |_, profile| {
                        seen.lock().unwrap().push(profile);
                        let source: String = sources.lock().unwrap().pop_front().unwrap();
                        Box::pin(async move {
                            Ok(Authorization::code(
                                "https://example.invalid".into(),
                                "Paste code".into(),
                                Arc::new(move |_| {
                                    let source = source.clone();
                                    Box::pin(async move { Ok(secret(&source)) })
                                }),
                            ))
                        })
                    }),
                    refresh: None,
                    revoke: None,
                    label: None,
                });
                draft.managed(
                    "fixture".into(),
                    Managed {
                        source: Arc::new(|value| match value.domain().ok()? {
                            credential::Value::OAuth(value) => {
                                value.access.as_str().map(str::to_owned)
                            }
                            _ => None,
                        }),
                        discard: Arc::new(move |source| {
                            let discarded = discarded.clone();
                            Box::pin(async move { discarded.lock().unwrap().push(source) })
                        }),
                    },
                );
            }
        })
        .unwrap();
    Fixture {
        store,
        service,
        registry,
        seen,
        sources,
        discarded,
        _registration: registration,
    }
}
async fn connect(
    fixture: &Fixture,
    label: Option<&str>,
    reconnect: Option<LosslessString>,
    source: &str,
) {
    fixture.sources.lock().unwrap().push_back(source.into());
    let time = now();
    let attempt = match reconnect {
        Some(id) => {
            fixture
                .registry
                .reconnect(
                    "fixture".into(),
                    "fixture".into(),
                    integration::Inputs(ycoding_schema::JsonObject::new()),
                    id,
                    time,
                )
                .await
        }
        None => {
            fixture
                .registry
                .connect(
                    "fixture".into(),
                    "fixture".into(),
                    integration::Inputs(ycoding_schema::JsonObject::new()),
                    label.map(Into::into),
                    time,
                )
                .await
        }
    }
    .unwrap();
    fixture
        .registry
        .complete(&"fixture".into(), &attempt.attempt_id, Some("code"), time)
        .await
        .unwrap();
}
fn credential_id(fixture: &Fixture, label: &str) -> LosslessString {
    fixture
        .service
        .list(&"fixture".into())
        .unwrap()
        .into_iter()
        .find(|row| row.label().as_str() == Some(label))
        .unwrap()
        .id()
        .clone()
}

#[compio::test]
async fn authorization_receives_label_and_sources_owned_by_other_profiles() {
    let fixture = fixture();
    connect(&fixture, Some("Work"), None, "work").await;
    connect(&fixture, Some("Home"), None, "home").await;
    let seen = fixture.seen.lock().unwrap();
    assert_eq!(seen[0].label.as_ref().unwrap().as_str(), Some("Work"));
    assert!(seen[0].taken.is_empty());
    assert_eq!(seen[1].label.as_ref().unwrap().as_str(), Some("Home"));
    assert_eq!(seen[1].taken, ["work"]);
    drop(seen);
    assert!(fixture.discarded.lock().unwrap().is_empty());
}

#[compio::test]
async fn reconnect_keeps_label_and_discards_the_replaced_source() {
    let fixture = fixture();
    connect(&fixture, Some("Work"), None, "legacy").await;
    connect(&fixture, Some("Home"), None, "home").await;
    let id = credential_id(&fixture, "Work");
    connect(&fixture, None, Some(id), "work").await;
    let seen = fixture.seen.lock().unwrap();
    assert_eq!(seen[2].label.as_ref().unwrap().as_str(), Some("Work"));
    assert_eq!(seen[2].taken, ["home"]);
    drop(seen);
    assert_eq!(fixture.discarded.lock().unwrap().as_slice(), ["legacy"]);
    assert_eq!(fixture.service.list(&"fixture".into()).unwrap().len(), 2);
}

#[compio::test]
async fn reconnect_into_the_same_source_discards_nothing() {
    let fixture = fixture();
    connect(&fixture, Some("Work"), None, "work").await;
    let id = credential_id(&fixture, "Work");
    connect(&fixture, None, Some(id), "work").await;
    assert!(fixture.discarded.lock().unwrap().is_empty());
}

#[compio::test]
async fn disconnect_discards_the_source_unless_another_profile_still_uses_it() {
    let fixture = fixture();
    connect(&fixture, Some("Work"), None, "shared").await;
    connect(&fixture, Some("Home"), None, "shared").await;
    connect(&fixture, Some("Play"), None, "play").await;
    let time = now();
    fixture
        .registry
        .remove(credential_id(&fixture, "Work"), time)
        .await
        .unwrap();
    assert!(fixture.discarded.lock().unwrap().is_empty());
    fixture
        .registry
        .remove(credential_id(&fixture, "Home"), time)
        .await
        .unwrap();
    fixture
        .registry
        .remove(credential_id(&fixture, "Play"), time)
        .await
        .unwrap();
    assert_eq!(
        fixture.discarded.lock().unwrap().as_slice(),
        ["shared", "play"]
    );
    fixture.store.shutdown().unwrap();
}
