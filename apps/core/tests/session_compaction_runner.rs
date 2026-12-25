use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use ycoding_core::{
    resources::{
        agent, attachment_store,
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{
        compaction_execution,
        compaction_job::AdmitInput,
        compaction_policy::{Info, resolve},
        context_manifest,
        model_switch::Outcome,
        run_coordinator::{Coordinator, Drain, DrainRequest, RunFuture},
        runner::{IngressError, Local, Services, WallClock},
        skill::{InstructionsFuture, Resolver, SkillsFuture},
        store::Service,
        summary_toon::{self, Memory},
    },
    tools::{
        policy::helper::{self, CompactionScope, ModelSelection},
        registry::Registry,
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, parse_json, session, session_compaction,
    session_message, session_pending, skill,
};
use ycoding_store::session::{
    ContextState, ContextStateTable, ManifestTable, Message, MessageTable, Revision, RevisionTable,
    Sequence, SequenceTable,
};

#[path = "session_support/guardrails.rs"]
mod guardrails;
#[path = "session_support/mod.rs"]
mod support;

async fn server(
    replies: Vec<String>,
) -> (
    String,
    async_channel::Receiver<JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    scripted(replies.into_iter().map(|reply| (200, reply)).collect()).await
}

async fn scripted(
    replies: Vec<(u16, String)>,
) -> (
    String,
    async_channel::Receiver<JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    scripted_with(replies, || std::future::ready(())).await
}

async fn received(stream: &mut compio::net::TcpStream) -> JsonValue {
    let mut request = Vec::new();
    let boundary = loop {
        let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
        assert!(read > 0);
        request.extend_from_slice(&buffer[..read]);
        if let Some(boundary) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break boundary + 4;
        }
    };
    let header = std::str::from_utf8(&request[..boundary]).unwrap();
    let length = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    let authorization = header
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(key, _)| key.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value.trim().to_string())
        })
        .unwrap_or_default();
    while request.len() - boundary < length {
        let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
        assert!(read > 0);
        request.extend_from_slice(&buffer[..read]);
    }
    let mut body =
        parse_json(std::str::from_utf8(&request[boundary..boundary + length]).unwrap()).unwrap();
    if let JsonValue::Object(body) = &mut body {
        body.insert(
            "_testAuthorization".into(),
            JsonValue::String(authorization.as_str().into()),
        );
    }
    body
}

async fn scripted_with<F: Future<Output = ()>>(
    replies: Vec<(u16, String)>,
    on_request: impl Fn() -> F + 'static,
) -> (
    String,
    async_channel::Receiver<JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(async move {
        for (status, reply) in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let body = received(&mut stream).await;
            send.try_send(body).unwrap();
            on_request().await;
            let kind = if status == 200 {
                "text/event-stream"
            } else {
                "application/json"
            };
            let response = format!(
                "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            stream.write_all(response.into_bytes()).await.0.unwrap();
        }
    });
    (address, receive, task)
}

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    ycoding_core::exec::timeout(std::time::Duration::from_secs(30), future)
        .await
        .expect("operation did not finish within 30 seconds")
}

fn sse(text: &str) -> String {
    format!(
        "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":3,\"completion_tokens\":2}}}}\n\ndata: [DONE]\n\n",
        ycoding_schema::stringify_json(&JsonValue::String(text.into()))
    )
}

fn local(store: &ycoding_store::Store, endpoint: &str) -> Local {
    local_with(store, endpoint, Default::default())
}

async fn select_current(service: &Service, name: &str) {
    service
        .publish(ycoding_store::session::NewEvent {
            id: "evt_current_model".into(),
            aggregate_id: "ses_one".into(),
            created: 3,
            type_: "session.model.selected.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"ses_one","model":{{"providerID":"openai","id":"{name}"}}}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}

struct Busy(see::sync::Sender<bool>);
impl Drain for Busy {
    fn drain(&self, mut request: DrainRequest) -> RunFuture {
        let _ = self.0.send_replace(true);
        Box::pin(async move {
            Err(ycoding_core::session::run_coordinator::Error::Interrupted(
                request.cancellation.cancelled().await,
            ))
        })
    }
}

async fn busy() -> (Coordinator, session::Id) {
    let started = see::sync::channel(false).0;
    let coordinator = Coordinator::new(Arc::new(Busy(started.clone())));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.wake(&id).unwrap();
    within(started.subscribe().wait_for(|started| *started))
        .await
        .unwrap();
    (coordinator, id)
}

fn selection(model: &str) -> ycoding_schema::model::Ref {
    ycoding_schema::model::Ref::decode(&parse_json(model).unwrap()).unwrap()
}

#[compio::test]
async fn ingress_rejects_invalid_selection_without_waiting_for_a_running_step() {
    let store = support::store();
    let service = Service::new(store.client());
    select_current(&service, "gpt-reasoning").await;
    let runner = local(&store, "http://127.0.0.1:1");
    let (coordinator, id) = busy().await;
    let boundary = ycoding_core::session::step_boundary::for_client(&store.client());
    let step = boundary.step_guard(&id).await;
    let target = selection(r#"{"providerID":"openai","id":"missing"}"#);
    let result = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(2),
        runner.switch_model(&coordinator, &id, &target, None),
    )
    .await;
    drop(step);
    coordinator.shutdown().await.unwrap();
    assert!(
        result
            .expect("model validation waited for the running Step")
            .is_err()
    );
    assert_eq!(count(&events(&store), "session.model.selected.1"), 1);
}

#[compio::test]
async fn ingress_switch_validates_and_serializes_successful_selections() {
    let store = support::store();
    let service = Service::new(store.client());
    select_current(&service, "gpt-reasoning").await;
    let runner = local(&store, "http://127.0.0.1:1");
    let (coordinator, id) = busy().await;
    assert!(
        runner
            .switch_model(
                &coordinator,
                &id,
                &selection(r#"{"providerID":"openai","id":"missing"}"#),
                None,
            )
            .await
            .is_err()
    );
    assert!(coordinator.active().contains(&id));
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.unwrap().id,
        "gpt-reasoning".into()
    );
    let first = selection(r#"{"providerID":"openai","id":"gpt-helper"}"#);
    let second = selection(r#"{"providerID":"openai","id":"gpt-reasoning"}"#);
    let (a, b) = futures_util::join!(
        runner.switch_model(&coordinator, &id, &first, None),
        runner.switch_model(&coordinator, &id, &second, None)
    );
    assert_eq!(a.unwrap(), Outcome::Switched);
    assert_eq!(b.unwrap(), Outcome::Switched);
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.unwrap().id,
        "gpt-reasoning".into()
    );
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_variant_and_package_failures_do_not_interrupt_or_write() {
    let store = support::store();
    let service = Service::new(store.client());
    select_current(&service, "gpt-helper").await;
    let configured = services(
        &store,
        "http://127.0.0.1:1",
        helper::Settings::default(),
        None,
    );
    let mut catalog = (*configured.models.catalog()).clone();
    catalog
        .providers
        .iter_mut()
        .find(|record| record.provider.id.0.as_str() == Some("openai"))
        .unwrap()
        .models
        .iter_mut()
        .find(|model| model.id.as_str() == Some("gpt-reasoning"))
        .unwrap()
        .package = Some("@fixture/unsupported".into());
    configured.models.replace(catalog).unwrap();
    let runner = Local::new(configured);
    let (coordinator, id) = busy().await;
    for (model, kind, message) in [
        (
            r#"{"providerID":"openai","id":"gpt-helper","variant":"missing"}"#,
            "model.variant",
            "Variant unavailable for openai/gpt-helper: missing",
        ),
        (
            r#"{"providerID":"openai","id":"gpt-reasoning"}"#,
            "model.unsupported",
            "Unsupported package for openai/gpt-reasoning: @fixture/unsupported",
        ),
    ] {
        let failure = runner
            .switch_model(&coordinator, &id, &selection(model), None)
            .await
            .unwrap_err();
        let IngressError::Execution(ycoding_core::session::run_coordinator::Error::Runner(error)) =
            failure
        else {
            panic!("unexpected failure: {failure:?}")
        };
        assert_eq!(error.r#type.as_str(), Some(kind));
        assert_eq!(error.message.as_str(), Some(message));
        assert!(coordinator.active().contains(&id));
        assert_eq!(events(&store).len(), 1);
        assert_eq!(
            service.get(&id).unwrap().unwrap().model.unwrap().id,
            "gpt-helper".into()
        );
    }
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_compacts_once_then_refits_before_publishing_the_model() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "older answer. ".repeat(3000));
    select_current(&service, "gpt-helper").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2)]).await;
    let runner = local(&store, &endpoint);
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    let target = ycoding_schema::model::Ref::decode(
        &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(
        within(runner.switch_model(
            &coordinator,
            &session::Id::new("ses_one").unwrap(),
            &target,
            None,
        ))
        .await
        .unwrap(),
        Outcome::Switched
    );
    within(server).await.unwrap();
    assert!(requests.recv().await.is_ok());
    let events = events(&store);
    let compacted = events
        .iter()
        .position(|(kind, _)| kind == "session.compaction.ended.2")
        .unwrap();
    let selected = events
        .iter()
        .rposition(|(kind, _)| kind == "session.model.selected.1")
        .unwrap();
    assert!(compacted < selected);
    assert_eq!(count(&events, "session.compaction.admitted.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_waits_through_fallback_and_applies_before_the_next_step() {
    use futures_util::FutureExt;

    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    select_current(&service, "gpt-reasoning").await;
    admit(&service, "First request").await;
    let (release, hold) = async_channel::bounded::<()>(1);
    let (endpoint, requests, server) = scripted_with(
        vec![
            (
                429,
                r#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#.into(),
            ),
            (200, sse("First answer")),
            (200, sse("Second answer")),
        ],
        move || {
            let hold = hold.clone();
            async move {
                let _ = hold.recv().await;
            }
        },
    )
    .await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configure_model_limit(&mut configured, "gpt-tiny", 20_000, 100);
    configured.configuration = Some(test_configuration(
        r#"{"model_fallbacks":{"openai/gpt-reasoning":["openai/gpt-tiny"]}}"#,
    ));
    let runner = Local::new(configured);
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    let id = session::Id::new("ses_one").unwrap();
    let target = selection(r#"{"providerID":"openai","id":"gpt-helper"}"#);
    let switch = async {
        let first = requests.recv().await.unwrap();
        assert_eq!(wire_field(&first, "model"), "gpt-reasoning");
        let mut switching = Box::pin(runner.switch_model(&coordinator, &id, &target, None));
        assert!(futures_util::poll!(&mut switching).is_pending());
        coordinator
            .transition(&id)
            .now_or_never()
            .expect("active tools must still be able to obtain a transition")
            .unwrap();
        w40_admit(&service, "msg_next", "Second request").await;
        assert_eq!(count(&events(&store), "session.model.selected.1"), 1);
        drop(release);
        assert_eq!(switching.await.unwrap(), Outcome::Switched);
    };
    let (ran, ()) = within(async { futures_util::join!(coordinator.run(&id), switch) }).await;
    ran.unwrap();
    within(server).await.unwrap();
    let fallback = requests.recv().await.unwrap();
    let next = requests.recv().await.unwrap();
    assert_eq!(wire_field(&fallback, "model"), "gpt-tiny");
    assert_eq!(wire_field(&next, "model"), "gpt-helper");
    assert!(text_of(next).contains("Second request"));
    let recorded = events(&store);
    let order = recorded
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| name.starts_with("session.step.") || *name == "session.model.selected.1")
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            "session.model.selected.1",
            "session.step.started.1",
            "session.step.rerouted.1",
            "session.step.ended.1",
            "session.model.selected.1",
            "session.step.started.1",
            "session.step.ended.1",
        ]
    );
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_releases_cancelled_and_conflicting_selections_without_waking_idle() {
    let store = support::store();
    let service = Service::new(store.client());
    select_current(&service, "gpt-reasoning").await;
    let runner = local(&store, "http://127.0.0.1:1");
    let coordinator = Coordinator::new(Arc::new(Busy(see::sync::channel(false).0)));
    let id = session::Id::new("ses_one").unwrap();
    let target = selection(r#"{"providerID":"openai","id":"gpt-helper"}"#);
    let boundary = ycoding_core::session::step_boundary::for_client(&store.client());
    let step = boundary.step_guard(&id).await;
    let mut switching = Box::pin(runner.switch_model(&coordinator, &id, &target, None));
    assert!(futures_util::poll!(&mut switching).is_pending());
    drop(switching);
    drop(step);
    drop(within(boundary.step_guard(&id)).await);
    let other = coordinator.transition(&id).await.unwrap();
    assert!(matches!(
        within(runner.switch_model(&coordinator, &id, &target, None)).await,
        Err(IngressError::Invalid(_))
    ));
    drop(other);
    assert_eq!(count(&events(&store), "session.model.selected.1"), 1);
    assert_eq!(
        within(runner.switch_model(&coordinator, &id, &target, None))
            .await
            .unwrap(),
        Outcome::Switched
    );
    assert_eq!(count(&events(&store), "session.model.selected.1"), 2);
    assert!(!coordinator.is_active(&id));
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_preserves_active_work_for_refused_and_valid_targets() {
    let store = support::store();
    let service = Service::new(store.client());
    select_current(&service, "gpt-reasoning").await;
    let runner = local(&store, "http://127.0.0.1:1");
    let (coordinator, id) = busy().await;
    let refused = runner
        .switch_model(
            &coordinator,
            &id,
            &selection(r#"{"providerID":"openai","id":"gpt-tiny"}"#),
            None,
        )
        .await;
    assert!(
        matches!(refused, Err(IngressError::Compaction(_))),
        "{refused:?}"
    );
    assert!(coordinator.active().contains(&id));
    assert_eq!(count(&events(&store), "session.model.selected.1"), 1);
    assert_eq!(
        within(runner.switch_model(
            &coordinator,
            &id,
            &selection(r#"{"providerID":"openai","id":"gpt-helper"}"#),
            None,
        ))
        .await
        .unwrap(),
        Outcome::Switched
    );
    assert!(coordinator.active().contains(&id));
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.unwrap().id,
        "gpt-helper".into()
    );
    coordinator.shutdown().await.unwrap();
}

fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    bytes.extend(width.to_be_bytes());
    bytes.extend(height.to_be_bytes());
    bytes.resize(4_000, 0);
    bytes
}

fn seed_answered(
    store: &ycoding_store::Store,
    file: Option<ycoding_schema::prompt::FileAttachment>,
    system: i64,
    tools: i64,
) {
    let files = file.map_or_else(String::new, |file| {
        format!(r#","files":[{}]"#, text_of(file.encode()))
    });
    let rows = [
        (
            "user",
            format!(r#"{{"text":"Look at this","time":{{"created":1,"consumed":1}}{files}}}"#),
        ),
        (
            "assistant",
            format!(
                r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-helper"}},"content":[{{"type":"text","text":"Seen"}}],"finish":"stop","time":{{"created":2,"completed":2}},"diagnostics":{{"contextBreakdown":{{"system":{system},"tools":{tools},"user":0,"assistant":0,"reasoning":0,"toolCalls":0,"other":0}}}}}}"#
            ),
        ),
    ];
    store
        .submit(move |tx| {
            for (seq, (kind, data)) in (1..).zip(rows) {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_answered_{seq}").as_str().into(),
                        session_id: "ses_one".into(),
                        type_: kind.into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(&data).unwrap(),
                    },
                )?;
            }
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 2,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn ingress_switch_counts_pictures_instructions_and_tools_and_keeps_the_model_that_fits() {
    for (label, size, system, tools, switched, compacted) in [
        ("text and tools fit", None, 2_000, 1_000, true, 0),
        ("tools alone do not fit", None, 4_000, 2_000, false, 1),
        ("small picture fits", Some((1_000, 750)), 100, 50, true, 0),
        (
            "large picture needs a summary",
            Some((3_000, 1_600)),
            200,
            100,
            true,
            1,
        ),
        (
            "large picture and tools never fit",
            Some((3_000, 1_600)),
            4_000,
            2_000,
            false,
            1,
        ),
    ] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        let (endpoint, _requests, server) = server(vec![helper_reply(2)]).await;
        let configured = services(&store, &endpoint, Default::default(), None);
        let file = size.map(|(width, height)| ycoding_schema::prompt::FileAttachment {
            content: configured
                .attachments
                .import(&picture(width, height))
                .unwrap(),
            mime: "image/png".into(),
            name: Some("picture.png".into()),
            description: None,
            mention: None,
        });
        seed_answered(&store, file, system, tools);
        select_current(&service, "gpt-helper").await;
        let runner = Local::new(configured);
        let coordinator = Coordinator::new(Arc::new(runner.clone()));
        let id = session::Id::new("ses_one").unwrap();
        let outcome = within(runner.switch_model(
            &coordinator,
            &id,
            &selection(r#"{"providerID":"openai","id":"gpt-reasoning"}"#),
            None,
        ))
        .await
        .unwrap();
        assert_eq!(
            outcome == Outcome::Switched,
            switched,
            "{label}: {outcome:?}"
        );
        assert_eq!(
            service.get(&id).unwrap().unwrap().model.unwrap().id,
            if switched {
                "gpt-reasoning"
            } else {
                "gpt-helper"
            }
            .into(),
            "{label}"
        );
        assert_eq!(
            count(&events(&store), "session.compaction.admitted.2"),
            compacted,
            "{label}"
        );
        drop(server);
        coordinator.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn ingress_switch_refuses_a_target_whose_compaction_fails_and_keeps_the_prior_model() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "older answer. ".repeat(3000));
    select_current(&service, "gpt-tiny").await;
    let runner = without_summary_room(&store, "http://127.0.0.1:1", Default::default());
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    let id = session::Id::new("ses_one").unwrap();
    let outcome = within(runner.switch_model(
        &coordinator,
        &id,
        &selection(r#"{"providerID":"openai","id":"gpt-reasoning"}"#),
        None,
    ))
    .await
    .unwrap();
    let Outcome::Blocked(blocked) = outcome else {
        panic!("an unfit target must be refused: {outcome:?}")
    };
    assert_eq!(blocked.current_model.id, "gpt-tiny".into());
    assert_eq!(blocked.target_model.id, "gpt-reasoning".into());
    assert_eq!(blocked.target_safe_input_tokens.get(), 5_000);
    assert_eq!(
        blocked.required_reduction_tokens.get(),
        blocked.current_context_tokens.get() - 5_000 + 1
    );
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.failed.2"), 1);
    assert_eq!(count(&recorded, "session.model.selected.1"), 1);
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.unwrap().id,
        "gpt-tiny".into()
    );
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_switch_rebinds_a_profile_for_the_same_model_and_clears_it_when_the_profile_is_dropped()
 {
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    let key = |value: &str| {
        ycoding_store::resources::Secret::new(
            ycoding_schema::ObjectEncoder::new()
                .field("type", "key")
                .field("key", value)
                .finish(),
        )
        .unwrap()
    };
    let work = credentials
        .create(
            "cred_work".into(),
            "openai".into(),
            Some("Work".into()),
            key("fixture-work-key"),
            1,
        )
        .await
        .unwrap();
    let personal = credentials
        .create(
            "cred_personal".into(),
            "openai".into(),
            Some("Personal".into()),
            key("fixture-personal-key"),
            2,
        )
        .await
        .unwrap();
    let runner = local(&store, "http://127.0.0.1:1");
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    let id = session::Id::new("ses_one").unwrap();
    for (profile, credential) in [
        ("Work", work.id()),
        ("Personal", personal.id()),
        ("Personal", personal.id()),
    ] {
        let target = selection(&format!(
            r#"{{"providerID":"openai","id":"gpt-reasoning","profile":"{profile}"}}"#
        ));
        assert_eq!(
            within(runner.switch_model(&coordinator, &id, &target, None))
                .await
                .unwrap(),
            Outcome::Switched
        );
        assert_eq!(
            service
                .profile_binding(&id)
                .unwrap()
                .unwrap()
                .credential_id
                .0,
            *credential
        );
        assert_eq!(service.get(&id).unwrap().unwrap().model.unwrap(), target);
    }
    assert_eq!(count(&events(&store), "session.profile.bound.1"), 3);
    assert_eq!(
        within(runner.switch_model(
            &coordinator,
            &id,
            &selection(r#"{"providerID":"openai","id":"gpt-reasoning"}"#),
            None,
        ))
        .await
        .unwrap(),
        Outcome::Switched
    );
    assert!(service.profile_binding(&id).unwrap().is_none());
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.unwrap().profile,
        None
    );
    assert_eq!(count(&events(&store), "session.profile.bound.1"), 4);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_compact_while_busy_replaces_a_waiting_job_of_other_settings_without_interrupting_the_drain()
 {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "older answer. ".repeat(3000));
    select_current(&service, "gpt-reasoning").await;
    let existing = service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: session::Id::new("ses_one").unwrap(),
                trigger: session_compaction::Trigger::Automatic,
                requested_through_message: session_message::Id::new("msg_old_assistant").unwrap(),
                requested_through_seq: 2,
                base_context_revision: 0,
                target_max_input_tokens: 4_200,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            1,
        )
        .await
        .unwrap();
    let (endpoint, requests, server) = server(vec![helper_reply(2)]).await;
    let runner = local(&store, &endpoint);
    let (coordinator, id) = busy().await;
    let job = within(runner.compact(
        &id,
        Some(compaction_execution::job_id(&"cmp_manual".into()).unwrap()),
    ))
    .await
    .unwrap();
    within(server).await.unwrap();
    assert!(requests.recv().await.is_ok());
    assert_eq!(job.id.as_str(), Some("cmp_manual"));
    assert_eq!(job.status.as_str(), Some("ended"));
    let replaced = service
        .compaction_job(&compaction_execution::job_id(&existing.id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(replaced.error_code.unwrap().as_str(), Some("superseded"));
    assert!(coordinator.active().contains(&id));
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 2);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn ingress_compact_refuses_a_session_without_a_completed_boundary() {
    let store = support::store();
    let refused = local(&store, "http://127.0.0.1:1")
        .compact(&session::Id::new("ses_one").unwrap(), None)
        .await;
    assert!(
        matches!(&refused, Err(IngressError::Compaction(error)) if error.to_string() == "Session has no completed message boundary to compact"),
        "{refused:?}"
    );
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
}

#[compio::test]
async fn ingress_skill_duplicate_load_and_agent_switch_preserve_one_activation_and_reason() {
    let store = support::store();
    let service = Service::new(store.client());
    let skill = skill::Info::decode(&parse_json(r#"{"id":"audit","name":"Audit","location":"/project/audit/SKILL.md","content":"Audit guidance"}"#).unwrap()).unwrap();
    let runner =
        local_with_skill_resolver(&store, "http://127.0.0.1:1", Arc::new(SkillFixture(skill)));
    let id = session::Id::new("ses_one").unwrap();
    let skill_id = "audit".into();
    let (first, second) = futures_util::join!(
        runner.load_skill(&id, None, &skill_id),
        runner.load_skill(&id, None, &skill_id)
    );
    assert_ne!(first.unwrap(), second.unwrap());
    assert_eq!(service.skills(&id, &[]).unwrap().len(), 1);
    assert_eq!(count(&events(&store), "session.skill.activated.1"), 1);
    assert!(runner.switch_agent(&id, &"decision".into()).await.is_err());
    runner.switch_agent(&id, &"build".into()).await.unwrap();
    assert_eq!(
        service.skills(&id, &[]).unwrap()[0].state,
        ycoding_schema::session_skill_status::State::Inactive {
            inactive_reason: "agent_switched".into()
        }
    );
}

#[compio::test]
async fn ingress_skill_retry_with_same_message_id_is_idempotent_after_deactivation() {
    let store = support::store();
    let skill = skill::Info::decode(&parse_json(r#"{"id":"audit","name":"Audit","location":"/project/audit/SKILL.md","content":"Audit guidance"}"#).unwrap()).unwrap();
    let runner =
        local_with_skill_resolver(&store, "http://127.0.0.1:1", Arc::new(SkillFixture(skill)));
    let id = session::Id::new("ses_one").unwrap();
    let skill_id = "audit".into();
    let message = session_message::Id::new("msg_skill_retry").unwrap();
    assert!(
        runner
            .load_skill(&id, Some(message.clone()), &skill_id)
            .await
            .unwrap()
    );
    assert!(
        !runner
            .load_skill(&id, Some(message.clone()), &skill_id)
            .await
            .unwrap()
    );
    runner.switch_agent(&id, &"build".into()).await.unwrap();
    assert!(
        !runner
            .load_skill(&id, Some(message), &skill_id)
            .await
            .unwrap()
    );
    assert_eq!(count(&events(&store), "session.skill.activated.1"), 1);
}

fn local_with_skill_resolver(
    store: &ycoding_store::Store,
    endpoint: &str,
    skill_resolver: Arc<dyn Resolver>,
) -> Local {
    local_with_resolver(store, endpoint, Default::default(), Some(skill_resolver))
}

fn pinned(reference: &str) -> helper::Settings {
    helper::Settings {
        compaction_scopes: BTreeMap::from([(
            CompactionScope::Main,
            ModelSelection::Model(
                ycoding_schema::model::Ref::decode(&parse_json(reference).unwrap()).unwrap(),
            ),
        )]),
        ..helper::Settings::default()
    }
}

fn local_with(store: &ycoding_store::Store, endpoint: &str, helpers: helper::Settings) -> Local {
    local_with_resolver(store, endpoint, helpers, None)
}

fn local_with_resolver(
    store: &ycoding_store::Store,
    endpoint: &str,
    helpers: helper::Settings,
    skill_resolver: Option<Arc<dyn Resolver>>,
) -> Local {
    Local::new(services(store, endpoint, helpers, skill_resolver))
}

fn test_policy() -> ycoding_core::session::compaction_policy::Resolved {
    resolve(&[Info {
        context_safety_margin_tokens: Some(1_000),
        ..Info::default()
    }])
}

fn services(
    store: &ycoding_store::Store,
    endpoint: &str,
    helpers: helper::Settings,
    skill_resolver: Option<Arc<dyn Resolver>>,
) -> Services {
    let models =
        include_str!("fixtures/model-catalog/models-dev-reasoning.json")
            .replacen(
                "\"limit\": { \"context\": 128000, \"output\": 8192 }",
                "\"limit\": { \"context\": 6000, \"output\": 100 }",
                1,
            )
            .replacen(
                "\"models\": {\n      \"gpt-reasoning\": {",
                "\"models\": {\n      \"gpt-tiny\": {\"id\":\"gpt-tiny\",\"name\":\"GPT Tiny\",\"release_date\":\"2026-01-01\",\"attachment\":false,\"reasoning\":false,\"temperature\":true,\"tool_call\":true,\"limit\":{\"context\":900,\"output\":100}},\n      \"gpt-helper\": {\"id\":\"gpt-helper\",\"name\":\"GPT Helper\",\"release_date\":\"2026-01-01\",\"attachment\":false,\"reasoning\":false,\"temperature\":true,\"tool_call\":true,\"limit\":{\"context\":20000,\"output\":2000}},\n      \"gpt-reasoning\": {",
                1,
            );
    let mut catalog = Catalog::new(models_dev::normalize(&parse_json(&models).unwrap()).unwrap());
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        store: Service::new(store.client()),
        events: ycoding_core::event_feed::Feed::attach(&store.client()),
        location: ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap(),
        models: Arc::new(model::Resolver::new(catalog)),
        agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("build".into()),
        ])),
        credentials: credential::Service::new(store.client()),
        tools: Arc::new(Registry::new(
            Arc::new(ycoding_core::resources::tool_output_store::Store::new(
                &ycoding_core::resources::config::Roots::development(
                    &std::env::temp_dir().join("ycoding-compaction-output"),
                )
                .unwrap(),
            )),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        )),
        attachments: Arc::new(
            attachment_store::Store::new(
                std::env::temp_dir().join("ycoding-compaction-attachments"),
            )
            .unwrap(),
        ),
        instructions: Vec::new(),
        analysis: None,
        clock,
        executor: Arc::new(ycoding_ai::route::Executor::new(
            ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: test_policy(),
        guardrails: guardrails::guardrails(store),
        helpers,
        skill_resolver,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        claude: None,
        auth: None,
    }
}

fn seed_context(store: &ycoding_store::Store) {
    store
        .submit(|tx| {
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn seed_history(store: &ycoding_store::Store, big: String) {
    store
        .submit(move |tx| {
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_old_user".into(),
                    session_id: "ses_one".into(),
                    type_: "user".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(
                        r#"{"text":"Earlier question","time":{"created":1,"consumed":1}}"#,
                    )
                    .unwrap(),
                },
            )?;
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_old_assistant".into(),
                    session_id: "ses_one".into(),
                    type_: "assistant".into(),
                    seq: 2,
                    time_created: 2,
                    time_updated: 2,
                    data: parse_json(&format!(
                        r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":2,"completed":2}}}}"#,
                        ycoding_schema::stringify_json(&JsonValue::String(big.as_str().into()))
                    ))
                    .unwrap(),
                },
            )?;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 2,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

async fn admit(service: &Service, text: &str) {
    admit_as(service, "msg_input", text).await;
}

async fn admit_as(service: &Service, message: &str, text: &str) {
    admit_in(service, "ses_one", message, text).await;
}

async fn admit_in(service: &Service, owner: &str, message: &str, text: &str) {
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new(message).unwrap(),
            session_id: session::Id::new(owner).unwrap(),
            input: session_pending::Message::decode(
                &parse_json(&format!(
                    r#"{{"type":"user","data":{{"text":{}}},"delivery":"steer"}}"#,
                    ycoding_schema::stringify_json(&JsonValue::String(text.into()))
                ))
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(message.replacen("msg_", "evt_", 1)).unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

fn events(store: &ycoding_store::Store) -> Vec<(String, JsonValue)> {
    events_of(store, "ses_one")
}

fn events_of(store: &ycoding_store::Store, owner: &str) -> Vec<(String, JsonValue)> {
    let prefix = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&owner.into())]);
    store
        .snapshot()
        .unwrap()
        .index_range::<ycoding_store::session::EventTable>(
            "event_aggregate_seq_idx",
            ycoding_store::IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 1000,
            },
        )
        .unwrap()
        .into_iter()
        .map(|event| {
            (
                event.record.type_.as_str().unwrap().to_string(),
                event.record.data,
            )
        })
        .collect()
}

fn all_events(store: &ycoding_store::Store) -> Vec<(String, JsonValue)> {
    store
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::session::EventTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            usize::MAX,
        )
        .unwrap()
        .into_iter()
        .map(|event| (event.type_.as_str().unwrap().to_string(), event.data))
        .collect()
}

fn count(events: &[(String, JsonValue)], kind: &str) -> usize {
    events.iter().filter(|(name, _)| name == kind).count()
}

fn requests_of(
    store: &ycoding_store::Store,
    session: &str,
) -> Vec<ycoding_store::resources::Request> {
    ycoding_store::resources::requests(
        &store.snapshot().unwrap(),
        &session.into(),
        ycoding_store::IndexOrder::Ascending,
        None,
        100,
    )
    .unwrap()
    .into_iter()
    .map(|entry| entry.record)
    .collect()
}

fn helper_reply(through_sequence: i64) -> String {
    sse(&summary_toon::encode(&Memory {
        through_sequence,
        objective: "Preserve HELPER-OBJECTIVE-1".into(),
        in_progress: vec![],
        pending: vec![],
        blocked: vec![],
        decision: vec![],
        skill: vec![],
        requirements: vec![],
        acceptance_criteria: vec![],
        current_state: "Helper state".into(),
        facts: vec![],
        preferences: vec![],
        constraints: vec![],
        completed: vec![],
        unresolved: vec![],
        important_identifiers: vec![],
        continuation: "Continue".into(),
    }))
}

struct SkillFixture(skill::Info);
impl Resolver for SkillFixture {
    fn list(&self) -> SkillsFuture<'_> {
        let skill = self.0.clone();
        Box::pin(async move { Ok(vec![skill]) })
    }

    fn instructions<'a>(&'a self, info: &'a skill::Info) -> InstructionsFuture<'a> {
        Box::pin(async move {
            Ok(format!(
                "<skill_content name=\"{}\">\n{}\n</skill_content>",
                info.name.as_str().unwrap(),
                info.content.as_str().unwrap()
            )
            .into())
        })
    }
}

#[compio::test]
async fn current_input_skill_is_reactivated_after_completed_compaction_before_request() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_skill_input").unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"Use audit","metadata":{"skills":[{"id":"audit"}]}},"delivery":"steer"}"#).unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_skill_input").unwrap(),
            created: 2,
        })
        .await
        .unwrap();
    let info = skill::Info::decode(
        &parse_json(r#"{"id":"audit","name":"Audit","location":"/skills/audit/SKILL.md","content":"REQUIRED-AUDIT-INSTRUCTIONS"}"#).unwrap(),
    )
    .unwrap();
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local_with_skill_resolver(
        &store,
        &endpoint,
        Arc::new(SkillFixture(info)),
    )));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let helper = ycoding_schema::stringify_json(&within(requests.recv()).await.unwrap());
    let step = ycoding_schema::stringify_json(&within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(helper.contains("up to and including 2"));
    assert_eq!(step.matches("REQUIRED-AUDIT-INSTRUCTIONS").count(), 1);
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    assert_eq!(count(&recorded, "session.input.promoted.1"), 1);
    assert_eq!(count(&recorded, "session.skill.activated.1"), 1);
    let statuses = service
        .skills(&session::Id::new("ses_one").unwrap(), &[])
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(
        statuses[0].state,
        ycoding_schema::session_skill_status::State::Active
    );
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_request_over_the_limit_is_compacted_through_a_hidden_helper_before_the_step_request() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let helper = ycoding_schema::stringify_json(&within(requests.recv()).await.unwrap());
    let step_value = within(requests.recv()).await.unwrap();
    let step = ycoding_schema::stringify_json(&step_value);
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(helper.contains("up to and including 2"));
    assert!(!helper.contains("\"tools\""));
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(step.contains("HELPER-OBJECTIVE-1"));
    assert!(step.contains("Answer the prompt"));
    assert!(!step.contains(&"earlier answer detail. ".repeat(60)));
    let JsonValue::Object(body) = &step_value else {
        panic!("step request is not an object")
    };
    let Some(JsonValue::Array(messages)) = body.get(&"messages".into()) else {
        panic!("step request has no messages")
    };
    let conversation: usize = messages[1..]
        .iter()
        .map(|message| ycoding_schema::stringify_json(message).len())
        .sum();
    assert!(conversation < 6_000, "conversation len {conversation}");

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.started.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    let state = store
        .snapshot()
        .unwrap()
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .unwrap();
    assert_eq!(state.revision, 1);

    let job = recorded
        .iter()
        .find(|(name, _)| name == "session.compaction.admitted.2")
        .map(|(_, data)| ycoding_schema::stringify_json(data))
        .unwrap();
    let job_id = job
        .split("\"jobID\":\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let child = format!(
        "ses_compaction_{}",
        &ycoding_core::session::prompt_cache::sha256(job_id)[..24]
    );
    let child_info = service
        .get(&session::Id::new(child.clone()).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        child_info.parent_id,
        Some(session::Id::new("ses_one").unwrap())
    );
    let helper_requests = requests_of(&store, &child);
    assert_eq!(helper_requests.len(), 1);
    assert_eq!(helper_requests[0].source.as_str(), Some("compaction"));
    let owner_requests = requests_of(&store, "ses_one");
    assert_eq!(owner_requests.len(), 1);
    assert_eq!(owner_requests[0].source.as_str(), Some("step"));
    coordinator.shutdown().await.unwrap();
}

fn activated_manifest(store: &ycoding_store::Store) -> context_manifest::Manifest {
    let snapshot = store.snapshot().unwrap();
    let state = snapshot
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .unwrap();
    let row = snapshot
        .get::<ManifestTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&state.manifest_digest.unwrap()),
        ]))
        .unwrap()
        .unwrap();
    context_manifest::parse_manifest(row.content.value()).unwrap()
}

#[compio::test]
async fn the_activated_manifest_protects_the_live_state_and_the_summary_retains_its_text() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(1_200)),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    within(requests.recv()).await.unwrap();
    within(requests.recv()).await.unwrap();
    within(server).await.unwrap();

    let manifest = activated_manifest(&store);
    assert_eq!(
        manifest
            .protected_state
            .iter()
            .map(|entry| entry.source.as_str())
            .collect::<Vec<_>>(),
        [
            "autonomy",
            "goal",
            "guardrails",
            "instructions",
            "orchestration",
            "pending_work",
            "permissions",
            "todos"
        ]
    );
    assert!(
        manifest
            .protected_state
            .iter()
            .all(|entry| entry.digest.to_utf8().unwrap().len() == 64)
    );
    assert!(
        manifest
            .summary
            .unwrap()
            .text
            .to_utf8()
            .unwrap()
            .contains("Authoritative current Session state (JSON):")
    );
    coordinator.shutdown().await.unwrap();
}

fn wire_field(body: &JsonValue, name: &str) -> String {
    let JsonValue::Object(body) = body else {
        panic!("request body is not an object")
    };
    match body.get(&name.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().unwrap(),
        other => panic!("request body has no {name}: {other:?}"),
    }
}

fn helper_session_of(recorded: &[(String, JsonValue)]) -> session::Id {
    let job = recorded
        .iter()
        .find(|(name, _)| name == "session.compaction.admitted.2")
        .map(|(_, data)| ycoding_schema::stringify_json(data))
        .unwrap();
    let job_id = job
        .split("\"jobID\":\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    session::Id::new(format!(
        "ses_compaction_{}",
        &ycoding_core::session::prompt_cache::sha256(job_id)[..24]
    ))
    .unwrap()
}

async fn compact_with(
    store: &ycoding_store::Store,
    helpers: helper::Settings,
    replies: Vec<String>,
) -> (Vec<JsonValue>, Vec<(String, JsonValue)>) {
    let service = Service::new(store.client());
    seed_context(store);
    seed_history(
        store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(1_200)),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(replies).await;
    let coordinator = Coordinator::new(Arc::new(local_with(store, &endpoint, helpers)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();
    let mut received = Vec::new();
    while let Ok(body) = requests.try_recv() {
        received.push(body);
    }
    (received, events(store))
}

#[compio::test]
async fn the_compaction_request_sends_the_summary_template_with_the_shared_line_once() {
    use ycoding_core::session::compaction_summary::SUMMARY_TEMPLATE;
    let store = support::store();
    let (requests, _) = compact_with(
        &store,
        helper::Settings::default(),
        vec![helper_reply(2), sse("Answer")],
    )
    .await;
    let [helper, _step] = requests.as_slice() else {
        panic!("expected a helper request and a step request")
    };
    let body: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(helper)).unwrap();
    let system = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "system")
        .map(|message| match &message["content"] {
            serde_json::Value::String(text) => text.clone(),
            parts => parts
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part["text"].as_str().unwrap())
                .collect(),
        })
        .collect::<Vec<_>>();
    assert_eq!(system, [SUMMARY_TEMPLATE]);
    assert_eq!(SUMMARY_TEMPLATE.matches("Make no mistakes. :)").count(), 1);
    assert_eq!(system.concat().matches("Make no mistakes. :)").count(), 1);
}

#[compio::test]
async fn a_pinned_compaction_model_runs_the_helper_on_that_model_and_leaves_the_step_model() {
    let store = support::store();
    let (requests, recorded) = compact_with(
        &store,
        pinned(r#"{"providerID":"openai","id":"gpt-helper"}"#),
        vec![helper_reply(2), sse("Answer")],
    )
    .await;
    let [helper, step] = requests.as_slice() else {
        panic!("expected a helper request and a step request")
    };
    assert_eq!(wire_field(helper, "model"), "gpt-helper");
    assert_eq!(wire_field(step, "model"), "gpt-reasoning");
    assert!(ycoding_schema::stringify_json(step).contains("<conversation-checkpoint>"));

    let child = Service::new(store.client())
        .get(&helper_session_of(&recorded))
        .unwrap()
        .unwrap();
    let selected = ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(
        &child.model.unwrap(),
    ));
    assert!(selected.contains("\"id\":\"gpt-helper\""));
}

#[compio::test]
async fn a_pinned_compaction_profile_binds_the_helper_session_to_its_own_credential() {
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let key = |value: &str| {
        ycoding_store::resources::Secret::new(
            ycoding_schema::ObjectEncoder::new()
                .field("type", "key")
                .field("key", value)
                .finish(),
        )
        .unwrap()
    };
    let work = credentials
        .create(
            "cred_work".into(),
            "openai".into(),
            Some("Work".into()),
            key("fixture-work-key"),
            1,
        )
        .await
        .unwrap();
    let personal = credentials
        .create(
            "cred_personal".into(),
            "openai".into(),
            Some("Personal".into()),
            key("fixture-personal-key"),
            2,
        )
        .await
        .unwrap();
    store
        .submit(|tx| {
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&"ses_one".into()),
                ]))?
                .unwrap();
            row.model = Some(ycoding_store::session::Document::new(
                parse_json(r#"{"providerID":"openai","id":"gpt-reasoning","profile":"Personal"}"#)
                    .unwrap(),
            )?);
            ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let (requests, recorded) = compact_with(
        &store,
        pinned(r#"{"providerID":"openai","id":"gpt-helper","profile":"Work"}"#),
        vec![helper_reply(2), sse("Answer")],
    )
    .await;
    let [helper, step] = requests.as_slice() else {
        panic!("expected a helper request and a step request")
    };
    assert_eq!(
        wire_field(helper, "_testAuthorization"),
        "Bearer fixture-work-key"
    );
    assert_eq!(
        wire_field(step, "_testAuthorization"),
        "Bearer fixture-personal-key"
    );

    let service = Service::new(store.client());
    let helper_binding = service
        .profile_binding(&helper_session_of(&recorded))
        .unwrap()
        .unwrap();
    assert_eq!(helper_binding.credential_id.0, *work.id());
    let owner_binding = service
        .profile_binding(&session::Id::new("ses_one").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(owner_binding.credential_id.0, *personal.id());
    credentials.shutdown().await.unwrap();
}

#[compio::test]
async fn an_unresolvable_compaction_model_falls_back_to_the_deterministic_summary_without_a_helper()
{
    let store = support::store();
    let (requests, recorded) = compact_with(
        &store,
        pinned(r#"{"providerID":"openai","id":"gpt-missing"}"#),
        vec![sse("Answer")],
    )
    .await;
    let [step] = requests.as_slice() else {
        panic!("expected only the step request")
    };
    assert_eq!(wire_field(step, "model"), "gpt-reasoning");
    assert!(ycoding_schema::stringify_json(step).contains("<conversation-checkpoint>"));
    assert!(!ycoding_schema::stringify_json(step).contains("HELPER-OBJECTIVE-1"));
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
}

#[compio::test]
async fn a_request_with_no_reducible_history_fails_the_step_before_any_provider_request() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    admit(&service, &"unreducible current request. ".repeat(1_000)).await;
    let (endpoint, requests, server) = server(vec![]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    assert!(requests.try_recv().is_err());
    assert_context_limit_failure(&store);
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_compacts_completed_shell_without_a_prior_context_revision() {
    let store = support::store();
    let service = Service::new(store.client());
    store.submit(|tx| {
        MessageTable::insert(tx, &Message {
            id: "msg_shell_only".into(), session_id: "ses_one".into(), type_: "synthetic".into(), seq: 1,
            time_created: 1, time_updated: 1,
            data: parse_json(&format!(r#"{{"text":{},"metadata":{{"source":"shell","state":"completed"}},"time":{{"created":1}}}}"#, text_of(JsonValue::String("shell output ".repeat(3_000).as_str().into())))).unwrap(),
        })?;
        SequenceTable::put(tx, &Sequence { aggregate_id: "ses_one".into(), seq: 1, owner_id: None })
    }).unwrap().wait().unwrap();
    admit(&service, "Continue after the shell").await;
    let (endpoint, requests, server) = server(vec![helper_reply(1), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let _helper = within(requests.recv()).await.unwrap();
    let step = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(step.contains("Continue after the shell"));
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(!step.contains(&"shell output ".repeat(50)));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_compacts_older_history_without_a_completed_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    store
        .submit(|tx| {
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_older_user".into(),
                    session_id: "ses_one".into(),
                    type_: "user".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(&format!(
                        r#"{{"text":{},"time":{{"created":1}}}}"#,
                        text_of(JsonValue::String(
                            "Earlier request ".repeat(3_000).as_str().into()
                        ))
                    ))
                    .unwrap(),
                },
            )?;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 1,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    admit(&service, "Current request").await;
    let (endpoint, requests, server) = server(vec![helper_reply(1), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let _helper = within(requests.recv()).await.unwrap();
    let step = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(step.contains("Current request"));
    assert!(step.contains("<conversation-checkpoint>"));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_compacts_earlier_history_with_an_unfinished_step() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer ".repeat(3_000));
    store.submit(|tx| {
        MessageTable::insert(tx, &Message {
            id: "msg_running".into(), session_id: "ses_one".into(), type_: "assistant".into(), seq: 3,
            time_created: 3, time_updated: 3,
            data: parse_json(r#"{"agent":"build","model":{"providerID":"openai","id":"gpt-reasoning"},"content":[{"type":"text","text":"Unfinished work"}],"time":{"created":3}}"#).unwrap(),
        })?;
        SequenceTable::put(tx, &Sequence { aggregate_id: "ses_one".into(), seq: 3, owner_id: None })
    }).unwrap().wait().unwrap();
    admit(&service, "Continue current work").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let _helper = within(requests.recv()).await.unwrap();
    let step = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(step.contains("Unfinished work"));
    assert!(step.contains("Continue current work"));
    assert!(step.contains("<conversation-checkpoint>"));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_compacts_many_small_turns_without_a_usable_helper_answer() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    store.submit(|tx| {
        for index in 0..20 {
            let user_seq = index * 2 + 1;
            let assistant_seq = user_seq + 1;
            MessageTable::insert(tx, &Message {
                id: format!("msg_user_{index}").as_str().into(), session_id: "ses_one".into(), type_: "user".into(), seq: user_seq,
                time_created: user_seq, time_updated: user_seq,
                data: parse_json(&format!(r#"{{"text":"Earlier question {index}","time":{{"created":{user_seq},"consumed":{user_seq}}}}}"#)).unwrap(),
            })?;
            MessageTable::insert(tx, &Message {
                id: format!("msg_answer_{index}").as_str().into(), session_id: "ses_one".into(), type_: "assistant".into(), seq: assistant_seq,
                time_created: assistant_seq, time_updated: assistant_seq,
                data: parse_json(&format!(r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":{assistant_seq},"completed":{assistant_seq}}}}}"#, text_of(JsonValue::String(format!("Earlier answer {index}: {}", "detail ".repeat(170)).as_str().into())))).unwrap(),
            })?;
        }
        SequenceTable::put(tx, &Sequence { aggregate_id: "ses_one".into(), seq: 40, owner_id: None })
    }).unwrap().wait().unwrap();
    admit(&service, "Continue the current task").await;
    let (endpoint, requests, mut server) = server(vec![sse("invalid"); 100]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    let recorded = events(&store);
    assert!(
        outcome.is_ok(),
        "{outcome:?}; ended={}, failed={}",
        count(&recorded, "session.compaction.ended.2"),
        count(&recorded, "session.compaction.failed.2")
    );
    assert!(count(&recorded, "session.compaction.ended.2") >= 1);
    let mut bodies = Vec::new();
    while let Ok(body) = requests.try_recv() {
        bodies.push(body);
    }
    let step = text_of(bodies.pop().expect("step request"));
    server.abort();
    assert!(step.contains("Continue the current task"));
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_first_request_does_not_reserve_the_full_unspecified_output_limit()
{
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    admit(&service, &"first request text. ".repeat(350)).await;
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let configured = services(&store, &endpoint, Default::default(), None);
    let mut catalog = (*configured.models.catalog()).clone();
    catalog.configure(&[parse_json(r#"{"providers":{"openai":{"models":{"gpt-reasoning":{"limit":{"context":6000,"output":3000}}}}}}"#).unwrap()]).unwrap();
    configured.models.replace(catalog).unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let request = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(request.contains("first request text."));
    let limit = request
        .split("\"max_tokens\":")
        .nth(1)
        .and_then(|rest| rest.split([',', '}']).next())
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!((1_000..3_000).contains(&limit), "{limit}");
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_previous_output_and_reasoning_do_not_inflate_input_pressure() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short answer".into());
    store.submit(|tx| {
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"msg_old_assistant".into())]);
        let mut row = tx.get::<MessageTable>(&key)?.unwrap();
        row.data = parse_json(r#"{"agent":"build","model":{"providerID":"openai","id":"gpt-reasoning"},"content":[{"type":"text","text":"short answer"}],"finish":"stop","time":{"created":2,"completed":2},"tokens":{"input":50,"output":5000,"reasoning":5000,"cache":{"read":0,"write":0}}}"#).unwrap();
        MessageTable::put(tx, &row)
    }).unwrap().wait().unwrap();
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let request = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(request.contains("short answer"));
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_cached_prompt_is_counted_once_across_requests() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    admit(&service, "First question").await;
    let first = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Answer\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":229576,\"completion_tokens\":320377,\"prompt_tokens_details\":{\"cached_tokens\":200194,\"cache_write_tokens\":29102}}}\n\ndata: [DONE]\n\n";
    let (endpoint, requests, server) = server(vec![first.into(), sse("Second answer")]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.context_safety_margin_tokens = 4_096;
    let mut catalog = (*configured.models.catalog()).clone();
    catalog.configure(&[parse_json(r#"{"providers":{"openai":{"models":{"gpt-reasoning":{"limit":{"context":500000,"input":368904,"output":0}}}}}}"#).unwrap()]).unwrap();
    configured.models.replace(catalog).unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_second").unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &parse_json(
                    r#"{"type":"user","data":{"text":"Second question"},"delivery":"steer"}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_second").unwrap(),
            created: 2,
        })
        .await
        .unwrap();
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let _first = within(requests.recv()).await.unwrap();
    let second = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(second.contains("Second question"));
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_failed_attempt_usage_is_not_next_request_pressure() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer".into());
    store.submit(|tx| {
        for (index, pressure) in [549953, 824904, 824962, 838010, 838656].into_iter().enumerate() {
            let seq = index as i64 + 3;
            MessageTable::insert(tx, &Message {
                id: format!("msg_failed_{index}").as_str().into(), session_id: "ses_one".into(),
                type_: "assistant".into(), seq, time_created: seq, time_updated: seq,
                data: parse_json(&format!(r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[],"time":{{"created":{seq},"completed":{seq}}},"error":{{"type":"context.limit","message":"budget"}},"tokens":{{"input":{pressure},"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}"#)).unwrap(),
            })?;
        }
        SequenceTable::put(tx, &Sequence { aggregate_id: "ses_one".into(), seq: 7, owner_id: None })
    }).unwrap().wait().unwrap();
    admit(&service, "Continue").await;
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    assert!(text_of(within(requests.recv()).await.unwrap()).contains("Continue"));
    within(server).await.unwrap();
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn input_budget_regression_compacts_completed_shell_output_after_model_switch() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer".into());
    store.submit(|tx| {
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"msg_old_assistant".into())]);
        let mut row = tx.get::<MessageTable>(&key)?.unwrap();
        row.data = parse_json(r#"{"agent":"build","model":{"providerID":"anthropic","id":"large-model"},"content":[{"type":"text","text":"earlier answer"}],"finish":"stop","time":{"created":2,"completed":2}}"#).unwrap();
        MessageTable::put(tx, &row)?;
        for (id, seq) in [("msg_shell_a", 3), ("msg_shell_b", 4)] {
            MessageTable::insert(tx, &Message {
                id: id.into(), session_id: "ses_one".into(), type_: "synthetic".into(), seq,
                time_created: seq, time_updated: seq,
                data: parse_json(&format!(r#"{{"text":{},"metadata":{{"source":"shell","state":"completed"}},"time":{{"created":{seq}}}}}"#, text_of(JsonValue::String("shell output detail ".repeat(55_000).as_str().into())))).unwrap(),
            })?;
        }
        SequenceTable::put(tx, &Sequence { aggregate_id: "ses_one".into(), seq: 4, owner_id: None })
    }).unwrap().wait().unwrap();
    admit(&service, "Continue after the model switch").await;
    let (endpoint, requests, server) = server(vec![helper_reply(4), sse("Answer")]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.context_safety_margin_tokens = 4_096;
    let mut catalog = (*configured.models.catalog()).clone();
    catalog.configure(&[parse_json(r#"{"providers":{"openai":{"models":{"gpt-reasoning":{"limit":{"context":500000,"output":128000}}}}}}"#).unwrap()]).unwrap();
    configured.models.replace(catalog).unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let helper = text_of(within(requests.recv()).await.unwrap());
    let request = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(request.contains("<conversation-checkpoint>"));
    assert!(request.contains("Continue after the model switch"));
    assert!(!request.contains(&"shell output detail ".repeat(50)));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn over_cap_history_compacts_even_when_current_input_exceeds_the_advisory_target() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(1_200));
    let input = "x".repeat(6_000);
    admit(&service, &input).await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    let helper = text_of(within(requests.recv()).await.unwrap());
    let step = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(helper.len() < (6_000 - 1_000 - 100) * 4);
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(step.contains(&input));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    assert_eq!(count(&events(&store), "session.step.ended.1"), 1);
    assert_eq!(service.get(&id).unwrap().unwrap().id, id);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_long_single_turn_continues_after_an_earlier_checkpoint() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(1_200));
    let (endpoint, _requests, helper_server) = server(vec![helper_reply(2)]).await;
    let id = session::Id::new("ses_one").unwrap();
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.keep_recent_messages = 0;
    let job = within(Local::new(configured).compact(&id, None))
        .await
        .unwrap();
    assert_eq!(job.status.as_str(), Some("ended"));
    within(helper_server).await.unwrap();
    let seq = store.submit(|tx| {
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
        let mut sequence = tx.get::<SequenceTable>(&key)?.unwrap();
        sequence.seq += 1;
        MessageTable::insert(tx, &Message {
            id: "msg_tail".into(), session_id: "ses_one".into(), type_: "assistant".into(),
            seq: sequence.seq, time_created: 4, time_updated: 4,
            data: parse_json(&format!(r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":4,"completed":4}}}}"#,
                text_of(JsonValue::String("long autonomous output. ".repeat(1_200).as_str().into())))).unwrap(),
        })?;
        SequenceTable::put(tx, &sequence)?;
        Ok(sequence.seq)
    }).unwrap().wait().unwrap();
    assert!(
        !service
            .model_history(&id)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry.message, session_message::Info::User(_)))
    );
    let (endpoint, requests, server) = server(vec![helper_reply(seq), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&id)).await.unwrap();
    let helper = text_of(within(requests.recv()).await.unwrap());
    let resumed = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(resumed.contains("<conversation-checkpoint>"));
    assert!(!resumed.contains(&"long autonomous output. ".repeat(60)));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 2);
    assert_eq!(service.get(&id).unwrap().unwrap().id, id);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_completed_step_can_compact_the_current_turns_large_input() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "Completed step".into());
    store
        .submit(|tx| {
            let key =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"msg_old_user".into())]);
            let mut row = tx.get::<MessageTable>(&key)?.unwrap();
            row.data = parse_json(&format!(
                r#"{{"text":{},"time":{{"created":1,"consumed":1}}}}"#,
                text_of(JsonValue::String(
                    "long current input. ".repeat(1_500).as_str().into()
                ))
            ))
            .unwrap();
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    let helper = text_of(within(requests.recv()).await.unwrap());
    let resumed = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(resumed.contains("<conversation-checkpoint>"));
    assert!(!resumed.contains(&"long current input. ".repeat(60)));
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    assert_eq!(service.get(&id).unwrap().unwrap().id, id);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn stale_usage_from_a_retained_pre_compaction_assistant_does_not_block_a_small_request() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short answer".into());
    store.submit(|tx| {
        for (id, data) in [
            ("msg_old_user", parse_json(&format!(r#"{{"text":{},"time":{{"created":1,"consumed":1}}}}"#, text_of(JsonValue::String("earlier question. ".repeat(1_200).as_str().into())))).unwrap()),
            ("msg_old_assistant", parse_json(r#"{"agent":"build","model":{"providerID":"openai","id":"gpt-reasoning"},"content":[{"type":"text","text":"short answer"}],"finish":"stop","time":{"created":2,"completed":2},"tokens":{"input":8000,"output":20,"reasoning":0,"cache":{"read":0,"write":0}}}"#).unwrap()),
        ] {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&id.into())]);
            let mut row = tx.get::<MessageTable>(&key)?.unwrap();
            row.data = data;
            MessageTable::put(tx, &row)?;
        }
        Ok(())
    }).unwrap().wait().unwrap();
    let (endpoint, _requests, helper_server) = server(vec![helper_reply(1)]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.keep_recent_messages = 1;
    let id = session::Id::new("ses_one").unwrap();
    let job = within(Local::new(configured).compact(&id, None))
        .await
        .unwrap();
    assert_eq!(job.status.as_str(), Some("ended"));
    within(helper_server).await.unwrap();
    assert!(service.model_history(&id).unwrap().iter().any(|entry| matches!(&entry.message, session_message::Info::Assistant(item) if item.tokens.as_ref().is_some_and(|tokens| tokens.input.get() == 8000.0))));
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&id)).await.unwrap();
    let resumed = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(resumed.contains("short answer"));
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 1);
    coordinator.shutdown().await.unwrap();
}

fn assert_context_limit_failure(store: &ycoding_store::Store) {
    let recorded = events(store);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    assert_eq!(count(&recorded, "session.step.ended.1"), 0);
    assert_eq!(count(&recorded, "session.step.failed.1"), 1);
    let failed = recorded
        .iter()
        .find(|(name, _)| name == "session.step.failed.1")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(failed.contains("\"type\":\"context.limit\""), "{failed}");
    assert!(failed.contains("input budget"), "{failed}");
}

#[compio::test]
async fn an_over_cap_request_without_context_state_fails_the_step_before_any_provider_request() {
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service, &"unreducible current request. ".repeat(1_000)).await;
    let (endpoint, requests, server) = server(vec![]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    assert!(requests.try_recv().is_err());
    assert_context_limit_failure(&store);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_request_under_the_limit_is_sent_without_compaction() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short earlier answer".into());
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let step = ycoding_schema::stringify_json(&within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(step.contains("short earlier answer"));
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn an_already_pending_job_is_settled_by_the_gate_instead_of_admitting_another() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(1_200)),
    );
    admit(&service, "Answer the prompt").await;
    let existing = service
        .compaction_admit(through("msg_old_assistant", 2), 1)
        .await
        .unwrap();
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let helper = text_of(within(requests.recv()).await.unwrap());
    let step = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(!step.contains(&"earlier answer detail. ".repeat(60)));

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    let ended = recorded
        .iter()
        .find(|(name, _)| name == "session.compaction.ended.2")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(ended.contains(&text_of(JsonValue::String(existing.id.clone()))));
    coordinator.shutdown().await.unwrap();
}

fn overflow() -> (u16, String) {
    (
        400,
        r#"{"error":{"message":"This model's maximum context length is 6000 tokens.","type":"invalid_request_error","code":"context_length_exceeded"}}"#.into(),
    )
}

fn text_of(value: JsonValue) -> String {
    ycoding_schema::stringify_json(&value)
}

#[compio::test]
async fn provider_overflow_compacts_when_current_input_exceeds_the_advisory_target() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(70));
    let input = "x".repeat(6_000);
    admit(&service, &input).await;
    let (endpoint, requests, server) = scripted(vec![
        overflow(),
        (200, helper_reply(2)),
        (200, sse("Answer")),
    ])
    .await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    let first = text_of(within(requests.recv()).await.unwrap());
    let helper = text_of(within(requests.recv()).await.unwrap());
    let second = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(first.contains("earlier answer detail"));
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(helper.len() < (6_000 - 1_000 - 100) * 4);
    assert!(second.contains("<conversation-checkpoint>"));
    assert!(second.contains(&input));
    assert!(second.len() < first.len());
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    assert_eq!(count(&events(&store), "session.step.ended.1"), 1);
    assert_eq!(service.get(&id).unwrap().unwrap().id, id);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn provider_overflow_after_a_tool_effect_does_not_repeat_the_effect() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_core::tools::registry::{DynamicTool, Options};

    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(200));
    admit(&service, "Run the tool and continue").await;
    let (endpoint, requests, server) = scripted(vec![
        (200, "data: {\"id\":\"tool\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_fixture\",\"type\":\"function\",\"function\":{\"name\":\"echo\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\ndata: {\"id\":\"tool\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n".into()),
        overflow(),
        (200, helper_reply(2)),
        (200, sse("Answer")),
    ])
    .await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configure_model_limit(&mut configured, "gpt-reasoning", 50_000, 100);
    let calls = Arc::new(AtomicUsize::new(0));
    let called = calls.clone();
    let _registration = configured
        .tools
        .register(
            vec![(
                "echo".into(),
                Arc::new(DynamicTool::new(
                    "Record one effect",
                    parse_json(r#"{"type":"object"}"#).unwrap(),
                    None,
                    None,
                    move |input, _| {
                        let called = called.clone();
                        Box::pin(async move {
                            called.fetch_add(1, Ordering::SeqCst);
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: input,
                                content: Vec::new(),
                            })
                        })
                    },
                )),
            )],
            Options::direct(),
        )
        .unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    let first = text_of(within(requests.recv()).await.unwrap());
    let rejected = text_of(within(requests.recv()).await.unwrap());
    let helper = text_of(within(requests.recv()).await.unwrap());
    let resumed = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(first.contains("\"name\":\"echo\""));
    assert!(rejected.contains("\"role\":\"tool\""));
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(resumed.contains("<conversation-checkpoint>"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(count(&events(&store), "session.compaction.ended.2"), 1);
    assert_eq!(service.get(&id).unwrap().unwrap().id, id);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_provider_context_overflow_rebuilds_the_same_step_once_after_a_forced_compaction() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(350)),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = scripted(vec![
        overflow(),
        (200, helper_reply(2)),
        (200, sse("Answer")),
    ])
    .await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let first = text_of(within(requests.recv()).await.unwrap());
    let helper = text_of(within(requests.recv()).await.unwrap());
    let second = text_of(within(requests.recv()).await.unwrap());
    within(server).await.unwrap();
    assert!(first.contains("OLD-MARKER"));
    assert!(!first.contains("<conversation-checkpoint>"));
    assert!(helper.contains("Output exactly one TOON document"));
    assert!(second.contains("<conversation-checkpoint>"));
    assert!(second.contains("HELPER-OBJECTIVE-1"));
    assert!(second.contains("Answer the prompt"));
    assert!(!second.contains(&"earlier answer detail. ".repeat(60)));
    assert!(second.len() < first.len());

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    assert_eq!(count(&recorded, "session.step.ended.1"), 1);
    assert_eq!(count(&recorded, "session.step.failed.1"), 0);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    let owner = requests_of(&store, "ses_one");
    assert_eq!(owner.len(), 1);
    assert_eq!(owner[0].attempts, 2);
    assert_eq!(owner[0].request, 1);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_second_context_overflow_after_the_rebuild_fails_the_step_without_a_third_attempt() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(350)),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) =
        scripted(vec![overflow(), (200, helper_reply(2)), overflow()]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    for _ in 0..3 {
        within(requests.recv()).await.unwrap();
    }
    assert!(requests.try_recv().is_err());

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    assert_eq!(count(&recorded, "session.step.ended.1"), 0);
    assert_eq!(count(&recorded, "session.step.failed.1"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    let failed = recorded
        .iter()
        .find(|(name, _)| name == "session.step.failed.1")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(failed.contains("\"type\":\"context.limit\""));
    assert!(failed.contains(
        "The provider still rejected the request for context overflow after one compaction rebase"
    ));
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_failed_forced_compaction_still_allows_exactly_one_more_attempt() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short earlier answer".into());
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) =
        scripted(vec![overflow(), (200, helper_reply(2)), overflow()]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    for _ in 0..3 {
        within(requests.recv()).await.unwrap();
    }
    assert!(requests.try_recv().is_err());

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.failed.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 0);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    assert_eq!(count(&recorded, "session.step.failed.1"), 1);
    let failed = recorded
        .iter()
        .find(|(name, _)| name == "session.step.failed.1")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(failed.contains("\"type\":\"context.limit\""));
    assert!(failed.contains("after one compaction rebase"));
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_context_overflow_with_nothing_to_reduce_fails_the_step_without_compacting() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = scripted(vec![overflow()]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    within(requests.recv()).await.unwrap();
    assert!(requests.try_recv().is_err());

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.step.started.1"), 1);
    assert_eq!(count(&recorded, "session.step.failed.1"), 1);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 0);
    coordinator.shutdown().await.unwrap();
}

fn insert_unconsumed_user(store: &ycoding_store::Store) {
    store
        .submit(|tx| {
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_pending_user".into(),
                    session_id: "ses_one".into(),
                    type_: "user".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(r#"{"text":"Unconsumed","time":{"created":1}}"#).unwrap(),
                },
            )?;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 1,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn through(message: &str, seq: i64) -> AdmitInput {
    AdmitInput {
        id: None,
        session: session::Id::new("ses_one").unwrap(),
        trigger: session_compaction::Trigger::Automatic,
        requested_through_message: session_message::Id::new(message).unwrap(),
        requested_through_seq: seq,
        base_context_revision: 0,
        target_max_input_tokens: ycoding_core::session::compaction_gate::target_input_tokens(5_000),
        config_digest: ycoding_core::session::compaction_policy::job_digest(
            &test_policy(),
            &ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
            )
            .unwrap(),
            "openai-compatible-chat",
        ),
        pressure: None,
    }
}

async fn claim_running(service: &Service) {
    use ycoding_core::session::compaction_job::{Lease, Target};
    service
        .compaction_claim(
            Target::Session(session::Id::new("ses_one").unwrap()),
            Lease {
                owner: "owner-a".into(),
                now: 2,
                expires_at: 100,
            },
        )
        .await
        .unwrap()
        .unwrap();
}

async fn fail_deterministically(service: &Service, message: &str, seq: i64) {
    use ycoding_core::session::compaction_job::FailInput;
    let mut input = through(message, seq);
    input.config_digest =
        ycoding_core::session::compaction_policy::admission_digest(&resolve(&[Info {
            context_safety_margin_tokens: Some(1_000),
            ..Info::default()
        }]));
    let job = service.compaction_admit(input, 1).await.unwrap();
    claim_running(service).await;
    service
        .compaction_fail(FailInput {
            id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
            owner: Some("owner-a".into()),
            code: session_compaction::FailureCode::ContextLimitUnresolved,
            now: 3,
        })
        .await
        .unwrap();
}

async fn complete_compaction(
    service: &Service,
    message: &str,
    seq: i64,
) -> ycoding_schema::LosslessString {
    use ycoding_core::session::compaction_job::EndInput;
    use ycoding_core::session::context_manifest::parse_manifest;
    use ycoding_schema::schema::NonNegativeInt;
    let job = service
        .compaction_admit(through(message, seq), 1)
        .await
        .unwrap();
    claim_running(service).await;
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{{"messageID":"{message}","seq":{seq}}},"protectedState":[],"exclusions":[],"inputTokens":10,"retainedTokens":5}}"#
    );
    let manifest = parse_manifest(&parse_json(&content).unwrap()).unwrap();
    let digest = ycoding_core::session::context_manifest::manifest_digest(&manifest);
    service
        .compaction_end(EndInput {
            basis: None,
            fence: None,
            id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
            owner: "owner-a".into(),
            manifest,
            revision: 1,
            boundary: session_compaction::Boundary {
                message_id: session_message::Id::new(message).unwrap(),
                seq: NonNegativeInt::new(seq).unwrap(),
            },
            metrics: session_compaction::Metrics {
                excluded_messages: NonNegativeInt::new(2).unwrap(),
                excluded_parts: NonNegativeInt::new(3).unwrap(),
                input_tokens: NonNegativeInt::new(10).unwrap(),
                retained_tokens: NonNegativeInt::new(5).unwrap(),
            },
            now: 40,
        })
        .await
        .unwrap();
    digest.as_str().into()
}

#[compio::test]
async fn input_budget_regression_restores_a_revision_with_a_durable_manifest() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(1_200));
    let (endpoint, _requests, server) = server(vec![helper_reply(2)]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.keep_recent_messages = 0;
    let job = within(Local::new(configured).compact(&id, None))
        .await
        .unwrap();
    assert_eq!(job.status.as_str(), Some("ended"));
    within(server).await.unwrap();
    let before = service.model_history(&id).unwrap();
    assert!(
        before
            .iter()
            .any(|entry| text_of(entry.message.encode()).contains("<conversation-checkpoint>"))
    );
    store
        .submit(|tx| {
            tx.delete::<ContextStateTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"ses_one".into()),
            ]))?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        service.ensure_compaction_revision(&id, 50).await.unwrap(),
        (1, true)
    );
    assert_eq!(service.model_history(&id).unwrap(), before);
}

#[compio::test]
async fn input_budget_regression_rejects_a_mismatched_restored_manifest() {
    use ycoding_store::session::Document;
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_history(&store, "earlier answer".into());
    let digest = complete_compaction(&service, "msg_old_assistant", 2).await;
    store.submit(move |tx| {
        tx.delete::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))?;
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&digest)]);
        let mut blob = tx.get::<ManifestTable>(&key)?.unwrap();
        blob.content = Document::new(parse_json(r#"{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{"messageID":"msg_old_user","seq":1},"protectedState":[],"exclusions":[],"inputTokens":10,"retainedTokens":5}"#).unwrap())?;
        ManifestTable::put(tx, &blob)
    }).unwrap().wait().unwrap();
    let before = service.model_history(&id).unwrap();
    let result = service.ensure_compaction_revision(&id, 50).await;
    assert!(
        matches!(
            result,
            Err(ycoding_store::Error::Rejected(
                "compaction context manifest does not match its digest"
            ))
        ),
        "{result:?}"
    );
    assert_eq!(service.model_history(&id).unwrap(), before);
}

#[compio::test]
async fn input_budget_regression_does_not_restore_a_revision_without_its_manifest() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_history(&store, "earlier answer".into());
    let digest = complete_compaction(&service, "msg_old_assistant", 2).await;
    store
        .submit(move |tx| {
            tx.delete::<ContextStateTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"ses_one".into()),
            ]))?;
            tx.delete::<ManifestTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&digest),
            ]))?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let before = service.model_history(&id).unwrap();
    let result = service.ensure_compaction_revision(&id, 50).await;
    assert!(
        matches!(
            result,
            Err(ycoding_store::Error::Rejected(
                "compaction context manifest is missing"
            ))
        ),
        "{result:?}"
    );
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"ses_one".into()),
            ]))
            .unwrap()
            .is_none()
    );
    assert_eq!(service.model_history(&id).unwrap(), before);
}

fn admitted_boundaries(store: &ycoding_store::Store, service: &Service) -> Vec<(String, i64)> {
    events(store)
        .into_iter()
        .filter(|(kind, _)| kind == "session.compaction.admitted.2")
        .map(|(_, data)| {
            let JsonValue::Object(data) = data else {
                panic!("an admitted event carries an object")
            };
            let Some(JsonValue::String(job)) = data.get(&"jobID".into()) else {
                panic!("an admitted event names its job")
            };
            let job = service
                .compaction_job(
                    &session_compaction::Id::decode(&JsonValue::String(job.clone())).unwrap(),
                )
                .unwrap()
                .unwrap();
            (
                job.requested_through_message_id.to_utf8().unwrap(),
                job.requested_through_seq,
            )
        })
        .collect()
}

fn stored(store: &ycoding_store::Store, id: &str) -> Message {
    store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&id.into()),
        ]))
        .unwrap()
        .unwrap()
}

fn is_marker(row: &Message, status: &str) -> bool {
    let JsonValue::Object(data) = &row.data else {
        return false;
    };
    row.type_.as_str() == Some("compaction")
        && matches!(
            data.get(&"status".into()),
            Some(JsonValue::String(value)) if value.as_str() == Some(status)
        )
}

const REFUSED: &str = "Session has no completed message boundary to compact";

#[compio::test]
async fn w48_r1_a_session_whose_only_closed_message_is_a_failed_marker_has_no_compaction_boundary()
{
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    insert_unconsumed_user(&store);
    fail_deterministically(&service, "msg_pending_user", 1).await;
    let refused = within(
        local(&store, "http://127.0.0.1:1").compact(&session::Id::new("ses_one").unwrap(), None),
    )
    .await;
    assert!(
        matches!(&refused, Err(IngressError::Compaction(error)) if error.to_string() == REFUSED),
        "{refused:?}"
    );
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 1);
}

#[compio::test]
async fn w48_r1_manual_compaction_skips_a_failed_marker_for_the_latest_complete_message() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short earlier answer".into());
    select_current(&service, "gpt-reasoning").await;
    fail_deterministically(&service, "msg_old_assistant", 2).await;
    let _ = within(
        local(&store, "http://127.0.0.1:1").compact(&session::Id::new("ses_one").unwrap(), None),
    )
    .await;
    let selected = stored(&store, "msg_current_model");
    assert!(!is_marker(&selected, "failed"));
    assert_eq!(
        admitted_boundaries(&store, &service),
        vec![
            ("msg_old_assistant".to_string(), 2),
            ("msg_current_model".to_string(), selected.seq)
        ]
    );
}

fn tiny_helper() -> helper::Settings {
    pinned(r#"{"providerID":"openai","id":"gpt-tiny"}"#)
}

/// A runner whose checkpoints may hold one byte, so that no summary fits.
fn without_summary_room(
    store: &ycoding_store::Store,
    endpoint: &str,
    helpers: helper::Settings,
) -> Local {
    let mut configured = services(store, endpoint, helpers, None);
    configured.compaction.max_manifest_bytes = 1;
    Local::new(configured)
}

fn configure(configured: &mut Services, settings: &str) {
    let mut catalog = (*configured.models.catalog()).clone();
    catalog.configure(&[parse_json(settings).unwrap()]).unwrap();
    configured.models.replace(catalog).unwrap();
}

#[compio::test]
async fn a_helper_that_cannot_keep_the_owners_limits_is_never_called_and_the_summary_is_local() {
    let thinking = |endpoint: &str| {
        format!(
            r#"{{"providers":{{"anthropic":{{"package":"@ycoding-ai/ai/providers/anthropic","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}},"models":{{"thinker":{{"name":"Thinker","limit":{{"context":100000,"output":8000}},"settings":{{"providerOptions":{{"anthropic":{{"thinking":{{"type":"enabled","budgetTokens":2048}}}}}}}}}}}}}}}}}}"#
        )
    };
    for (helper, limit) in [
        (r#"{"providerID":"openai","id":"gpt-tiny"}"#, 0),
        (r#"{"providerID":"anthropic","id":"thinker"}"#, 2_048),
    ] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_history(&store, "earlier answer detail. ".repeat(1_200));
        admit(&service, "Answer the prompt").await;
        let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
        let mut configured = services(&store, &endpoint, pinned(helper), None);
        configure(&mut configured, &thinking(&endpoint));
        configured.compaction.max_output_tokens = limit;
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        within(coordinator.run(&session::Id::new("ses_one").unwrap()))
            .await
            .unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();
        let step = within(requests.recv()).await.unwrap();
        assert_eq!(wire_field(&step, "model"), "gpt-reasoning");
        assert!(ycoding_schema::stringify_json(&step).contains("<conversation-checkpoint>"));
        assert!(requests.try_recv().is_err());
        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
        assert_eq!(count(&recorded, "session.compaction.failed.2"), 0);
        assert!(
            service
                .get(&helper_session_of(&recorded))
                .unwrap()
                .is_none(),
            "a helper that is not called has no Session"
        );
    }
}

#[compio::test]
async fn a_helper_request_keeps_the_owners_output_limit() {
    for (limit, sent) in [(700, 700.0), (5_000, 1_800.0), (0, 1_800.0)] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_history(&store, "earlier answer detail. ".repeat(1_200));
        admit(&service, "Answer the prompt").await;
        let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
        let mut configured = services(
            &store,
            &endpoint,
            pinned(r#"{"providerID":"openai","id":"gpt-helper"}"#),
            None,
        );
        configure(
            &mut configured,
            r#"{"providers":{"openai":{"models":{"gpt-helper":{"body":{"max_completion_tokens":1800}}}}}}"#,
        );
        configured.compaction.max_output_tokens = limit;
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        within(coordinator.run(&session::Id::new("ses_one").unwrap()))
            .await
            .unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();
        let JsonValue::Object(body) = within(requests.recv()).await.unwrap() else {
            panic!("a request is an object")
        };
        assert_eq!(
            body.get(&"max_completion_tokens".into()),
            Some(&JsonValue::Number(sent)),
            "limit {limit}"
        );
    }
}

/// Answers the first request with `opening` and then nothing until the caller hangs up, later ones
/// with `Answer`.
async fn stalling(
    opening: Option<String>,
) -> (
    String,
    async_channel::Receiver<()>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (ended, hung_up) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(async move {
        let (mut stalled, _) = listener.accept().await.unwrap();
        received(&mut stalled).await;
        if let Some(opening) = opening {
            stalled
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{opening}"
                    )
                    .into_bytes(),
                )
                .await
                .0
                .unwrap();
        }
        let holding = ycoding_core::exec::spawn_local(async move {
            while matches!(stalled.read(Vec::with_capacity(16)).await.0, Ok(read) if read > 0) {}
            ended.try_send(()).unwrap();
        });
        let (mut stream, _) = listener.accept().await.unwrap();
        received(&mut stream).await;
        let reply = sse("Answer");
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        holding.await.unwrap();
    });
    (address, hung_up, task)
}

#[compio::test]
async fn a_stalled_helper_ends_at_its_deadline_is_counted_once_and_frees_the_waiting_step() {
    let delta = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"conversation_memory:\"},\"finish_reason\":null}]}\n\n";
    for (opening, timeout_seconds, unbudgeted_seconds) in [
        (None, 0, 1),
        (Some(delta.to_owned()), 0, 1),
        (Some(delta.to_owned()), 1, 600),
    ] {
        let case = format!("{opening:?} {timeout_seconds}");
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_history(&store, "earlier answer detail. ".repeat(1_200));
        admit(&service, "Answer the prompt").await;
        let (endpoint, hung_up, server) = stalling(opening).await;
        let mut configured = services(&store, &endpoint, Default::default(), None);
        configured.compaction.timeout_seconds = timeout_seconds;
        configured.compaction.unbudgeted_seconds = unbudgeted_seconds;
        let generation = configured.generation.clone();
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        within(coordinator.run(&session::Id::new("ses_one").unwrap()))
            .await
            .unwrap();
        within(hung_up.recv()).await.unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();
        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.ended.2"), 1, "{case}");
        assert_eq!(count(&recorded, "session.step.started.1"), 1, "{case}");
        let helper = helper_session_of(&recorded);
        let calls = requests_of(&store, helper.as_lossless().as_str().unwrap());
        assert_eq!(calls.len(), 1, "{case}");
        assert_eq!(calls[0].attempts, 1);
        assert_eq!(
            calls[0].outcome.as_ref().and_then(|value| value.as_str()),
            Some("failed"),
            "{case}"
        );
        assert_ne!(calls[0].usage_reported, Some(1), "{case}");
        assert_eq!(
            events_of(&store, helper.as_lossless().as_str().unwrap())
                .iter()
                .filter(|(name, _)| name.starts_with("session.provider.request.recorded"))
                .count(),
            1,
            "{case}"
        );
        assert!(generation.live(&helper).is_none(), "{case}");
    }
}

#[test]
fn a_helper_deadline_always_exists() {
    let now = std::time::Instant::now();
    let after = |timeout_seconds| {
        let policy = resolve(&[Info {
            timeout_seconds: Some(timeout_seconds),
            ..Info::default()
        }]);
        policy.helper_deadline(now).duration_since(now).as_secs()
    };
    assert_eq!([after(0), after(1), after(1_200)], [600, 1, 1_200]);
    assert!(after(i64::MAX) >= 600);
}

#[compio::test]
async fn w48_r1_an_unchanged_deterministic_failure_is_not_readmitted_and_fails_the_over_cap_step() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![]).await;
    let coordinator = Coordinator::new(Arc::new(without_summary_room(
        &store,
        &endpoint,
        tiny_helper(),
    )));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    assert!(requests.try_recv().is_err());
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.failed.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 0);
    assert_context_limit_failure(&store);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn w48_r2_a_new_complete_message_after_a_deterministic_failure_admits_exactly_one_new_job() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    fail_deterministically(&service, "msg_old_assistant", 2).await;
    select_current(&service, "gpt-reasoning").await;
    admit(&service, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![]).await;
    let coordinator = Coordinator::new(Arc::new(without_summary_room(
        &store,
        &endpoint,
        tiny_helper(),
    )));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    assert!(requests.try_recv().is_err());
    assert_context_limit_failure(&store);
    let boundaries = admitted_boundaries(&store, &service);
    assert_eq!(boundaries.len(), 2, "{boundaries:?}");
    assert_eq!(boundaries[0], ("msg_old_assistant".to_string(), 2));
    assert_ne!(boundaries[1], boundaries[0]);
    assert!(boundaries[1].1 > 2);
    let boundary = stored(&store, &boundaries[1].0);
    assert_eq!(boundary.id.as_str(), Some("msg_current_model"));
    assert_eq!(boundary.seq, boundaries[1].1);
    assert_ne!(boundary.type_.as_str(), Some("compaction"));
    assert_eq!(count(&events(&store), "session.compaction.failed.2"), 2);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn w48_r3_a_completed_compaction_marker_remains_the_latest_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "short earlier answer".into());
    select_current(&service, "gpt-reasoning").await;
    complete_compaction(&service, "msg_old_assistant", 2).await;
    let _ = within(
        local(&store, "http://127.0.0.1:1").compact(&session::Id::new("ses_one").unwrap(), None),
    )
    .await;
    let boundaries = admitted_boundaries(&store, &service);
    assert_eq!(boundaries.len(), 2, "{boundaries:?}");
    assert_eq!(boundaries[0], ("msg_old_assistant".to_string(), 2));
    let boundary = stored(&store, &boundaries[1].0);
    assert_eq!(boundary.seq, boundaries[1].1);
    assert!(boundary.seq > stored(&store, "msg_current_model").seq);
    assert!(is_marker(&boundary, "completed"));
}

fn w40_anchor(session: &str, input: &str) -> JsonValue {
    parse_json(&format!(
        r#"{{"sessionID":"{session}","inputID":"{input}"}}"#
    ))
    .unwrap()
}

fn w40_stored<T: ycoding_schema::DomainDecode + ycoding_schema::DomainEncode>(
    anchor: &Option<ycoding_store::session::Document<T>>,
) -> Option<JsonValue> {
    anchor.as_ref().map(|anchor| anchor.value().clone())
}

fn w40_field(data: &JsonValue, key: &str) -> Option<JsonValue> {
    match data {
        JsonValue::Object(object) => object.get(&key.into()).cloned(),
        _ => None,
    }
}

fn w40_job(
    store: &ycoding_store::Store,
    recorded: &[(String, JsonValue)],
) -> (ycoding_store::session::Job, JsonValue) {
    let admitted = recorded
        .iter()
        .find(|(name, _)| name == "session.compaction.admitted.2")
        .map(|(_, data)| data.clone())
        .unwrap();
    let Some(JsonValue::String(job_id)) = w40_field(&admitted, "jobID") else {
        panic!("admission names no job")
    };
    let job = store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::session::JobTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&job_id),
        ]))
        .unwrap()
        .unwrap();
    (job, admitted)
}

fn w40_fact_anchor(
    store: &ycoding_store::Store,
    request: &ycoding_store::resources::Request,
) -> Option<JsonValue> {
    let fact = store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::resources::UsageAnalyticsRequestTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&request.id),
        ]))
        .unwrap()
        .unwrap();
    w40_stored(&fact.usage_anchor)
}

async fn w40_admit(service: &Service, input: &str, text: &str) {
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new(input).unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &parse_json(&format!(
                    r#"{{"type":"user","data":{{"text":{}}},"delivery":"steer"}}"#,
                    ycoding_schema::stringify_json(&JsonValue::String(text.into()))
                ))
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_{input}")).unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

async fn w40_over_limit(
    input: &str,
) -> (
    ycoding_store::Store,
    Vec<JsonValue>,
    Vec<(String, JsonValue)>,
) {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    w40_admit(&service, input, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();
    let mut bodies = Vec::new();
    while let Ok(body) = requests.try_recv() {
        bodies.push(body);
    }
    let recorded = events(&store);
    (store, bodies, recorded)
}

#[compio::test]
async fn w40_the_compaction_job_and_its_helper_request_inherit_the_prompt_current_at_admission() {
    let (store, bodies, recorded) = w40_over_limit("msg_input").await;
    assert_eq!(bodies.len(), 2);
    let expected = w40_anchor("ses_one", "msg_input");
    let (job, admitted) = w40_job(&store, &recorded);
    assert_eq!(w40_stored(&job.usage_anchor), Some(expected.clone()));
    assert_eq!(w40_field(&admitted, "usageAnchor"), Some(expected.clone()));

    let helper = requests_of(
        &store,
        helper_session_of(&recorded).as_lossless().as_str().unwrap(),
    );
    let owner = requests_of(&store, "ses_one");
    let (helper, owner) = (&helper[0], &owner[0]);
    assert_eq!(helper.source.as_str(), Some("compaction"));
    assert_eq!(owner.source.as_str(), Some("step"));
    for request in [helper, owner] {
        assert_eq!(w40_stored(&request.usage_anchor), Some(expected.clone()));
        assert_eq!(w40_fact_anchor(&store, request), Some(expected.clone()));
    }
}

#[compio::test]
async fn w40_a_job_admitted_without_an_anchor_keeps_its_helper_request_unanchored_while_the_step_is_anchored()
 {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!("OLD-MARKER {}", "earlier answer detail. ".repeat(1_200)),
    );
    w40_admit(&service, "msg_input", "Answer the prompt").await;
    let existing = service
        .compaction_admit(through("msg_old_assistant", 2), 1)
        .await
        .unwrap();
    assert!(existing.usage_anchor.is_none());
    let (endpoint, _requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();

    let recorded = events(&store);
    let (job, admitted) = w40_job(&store, &recorded);
    assert_eq!(job.id, existing.id);
    assert!(job.usage_anchor.is_none());
    assert_eq!(w40_field(&admitted, "usageAnchor"), None);
    let helper = requests_of(
        &store,
        helper_session_of(&recorded).as_lossless().as_str().unwrap(),
    );
    let owner = requests_of(&store, "ses_one");
    assert_eq!(helper[0].source.as_str(), Some("compaction"));
    assert!(helper[0].usage_anchor.is_none());
    assert_eq!(w40_fact_anchor(&store, &helper[0]), None);
    assert_eq!(
        w40_stored(&owner[0].usage_anchor),
        Some(w40_anchor("ses_one", "msg_input"))
    );
}

async fn w40_fixed_run(
    earlier: &str,
    next: &str,
) -> (
    ycoding_store::Store,
    Vec<JsonValue>,
    Vec<(String, JsonValue)>,
) {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    w40_admit(&service, earlier, "Earlier question").await;
    service
        .promote_input(
            &session::Id::new("ses_one").unwrap(),
            session_message::Id::new(earlier).unwrap().as_lossless(),
            2,
        )
        .await
        .unwrap();
    store
        .submit(|tx| {
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_old_assistant".into(),
                    session_id: "ses_one".into(),
                    type_: "assistant".into(),
                    seq: 2,
                    time_created: 2,
                    time_updated: 2,
                    data: parse_json(&format!(
                        r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":2,"completed":2}}}}"#,
                        ycoding_schema::stringify_json(&JsonValue::String(
                            format!("OLD-MARKER {}", "earlier answer detail. ".repeat(1_200))
                                .as_str()
                                .into()
                        ))
                    ))
                    .unwrap(),
                },
            )?;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 2,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    service
        .compaction_admit(
            AdmitInput {
                id: Some(
                    session_compaction::Id::decode(&JsonValue::String("cmp_w40_fixed".into()))
                        .unwrap(),
                ),
                ..through("msg_old_assistant", 2)
            },
            3,
        )
        .await
        .unwrap();
    w40_admit(&service, next, "Answer the prompt").await;
    let (endpoint, requests, server) = server(vec![helper_reply(2), sse("Answer")]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();
    let mut bodies = Vec::new();
    while let Ok(body) = requests.try_recv() {
        bodies.push(body);
    }
    let recorded = events(&store);
    (store, bodies, recorded)
}

#[compio::test]
async fn w40_the_helper_keeps_the_job_anchor_when_a_later_prompt_becomes_current_before_it_runs() {
    let (store, bodies, recorded) = w40_fixed_run("msg_p0", "msg_p1").await;
    assert_eq!(bodies.len(), 2);
    let (job, _) = w40_job(&store, &recorded);
    assert_eq!(
        w40_stored(&job.usage_anchor),
        Some(w40_anchor("ses_one", "msg_p0"))
    );
    let helper = requests_of(
        &store,
        helper_session_of(&recorded).as_lossless().as_str().unwrap(),
    );
    let owner = requests_of(&store, "ses_one");
    assert_eq!(
        w40_stored(&helper[0].usage_anchor),
        Some(w40_anchor("ses_one", "msg_p0"))
    );
    let step = owner
        .iter()
        .find(|request| request.source.as_str() == Some("step"))
        .unwrap();
    assert_eq!(
        w40_stored(&step.usage_anchor),
        Some(w40_anchor("ses_one", "msg_p1"))
    );
}

#[compio::test]
async fn w40_provider_request_bytes_and_cache_identity_do_not_depend_on_the_anchor() {
    let (store_a, bodies_a, recorded_a) = w40_fixed_run("msg_p0_a", "msg_p1_a").await;
    let (store_b, bodies_b, recorded_b) = w40_fixed_run("msg_p0_b", "msg_p1_b").await;
    assert_eq!(
        helper_session_of(&recorded_a),
        helper_session_of(&recorded_b)
    );
    assert_eq!(bodies_a.len(), 2);
    assert_eq!(bodies_a.len(), bodies_b.len());
    for (a, b) in bodies_a.iter().zip(&bodies_b) {
        let (a, b) = (
            ycoding_schema::stringify_json(a),
            ycoding_schema::stringify_json(b),
        );
        assert_eq!(a, b);
        for forbidden in ["causedBy", "usageAnchor", "msg_p0", "msg_p1", "inputID"] {
            assert!(!a.contains(forbidden), "{forbidden}");
        }
    }
    let identity = |store: &ycoding_store::Store, recorded: &[(String, JsonValue)]| {
        let helper = helper_session_of(recorded);
        [
            requests_of(store, "ses_one"),
            requests_of(store, helper.as_lossless().as_str().unwrap()),
        ]
        .concat()
        .into_iter()
        .map(|request| {
            (
                request.source,
                request.prompt_cache_key,
                request.system_digest,
                request.tool_digest,
                request.route_id,
            )
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(
        identity(&store_a, &recorded_a),
        identity(&store_b, &recorded_b)
    );
    for (store, earlier, next) in [
        (&store_a, "msg_p0_a", "msg_p1_a"),
        (&store_b, "msg_p0_b", "msg_p1_b"),
    ] {
        let step = requests_of(store, "ses_one")
            .into_iter()
            .find(|request| request.source.as_str() == Some("step"))
            .unwrap();
        assert_eq!(
            w40_stored(&step.usage_anchor),
            Some(w40_anchor("ses_one", next))
        );
        let (job, _) = w40_job(store, &events(store));
        assert_eq!(
            w40_stored(&job.usage_anchor),
            Some(w40_anchor("ses_one", earlier))
        );
    }
}

async fn scripted_with_helper(
    replies: Vec<(u16, String)>,
) -> (
    String,
    async_channel::Receiver<JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(async move {
        let mut remaining = std::collections::VecDeque::from(replies);
        while !remaining.is_empty() {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let boundary = loop {
                let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
                if let Some(boundary) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    break boundary + 4;
                }
            };
            let header = std::str::from_utf8(&request[..boundary]).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            while request.len() - boundary < length {
                let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let raw = std::str::from_utf8(&request[boundary..boundary + length]).unwrap();
            let body = parse_json(raw).unwrap();
            let serialized = ycoding_schema::stringify_json(&body);
            let (status, reply) = if serialized.contains("Output exactly one TOON document") {
                let through = serialized
                    .rsplit("up to and including ")
                    .next()
                    .and_then(|rest| rest.split('.').next())
                    .and_then(|digits| digits.parse::<i64>().ok())
                    .expect("compaction helper prompt includes through sequence");
                (200, helper_reply(through))
            } else {
                remaining.pop_front().unwrap()
            };
            send.try_send(body).unwrap();
            let kind = if status == 200 {
                "text/event-stream"
            } else {
                "application/json"
            };
            let response = format!(
                "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            stream.write_all(response.into_bytes()).await.0.unwrap();
        }
    });
    (address, receive, task)
}

fn drain_requests(requests: &async_channel::Receiver<JsonValue>) -> Vec<JsonValue> {
    let mut bodies = Vec::new();
    while let Ok(body) = requests.try_recv() {
        bodies.push(body);
    }
    bodies
}

fn step_bodies(received: &[JsonValue]) -> Vec<JsonValue> {
    received
        .iter()
        .filter(|body| !text_of((*body).clone()).contains("Output exactly one TOON document"))
        .cloned()
        .collect()
}

fn seed_turns(
    store: &ycoding_store::Store,
    turns: i64,
    detail_repeats: usize,
    last_tokens: Option<&str>,
) {
    let last_tokens = last_tokens.map(ToOwned::to_owned);
    store
        .submit(move |tx| {
            for turn in 0..turns {
                let user_seq = turn * 2 + 1;
                let assistant_seq = user_seq + 1;
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_user_{turn}").as_str().into(),
                        session_id: "ses_one".into(),
                        type_: "user".into(),
                        seq: user_seq,
                        time_created: user_seq,
                        time_updated: user_seq,
                        data: parse_json(&format!(
                            r#"{{"text":"Turn {turn} question","time":{{"created":{user_seq},"consumed":{user_seq}}}}}"#
                        ))
                        .unwrap(),
                    },
                )?;
                let answer = format!("Turn {turn} answer: {}", "detail ".repeat(detail_repeats));
                let tokens = if turn == turns - 1 {
                    last_tokens
                        .as_deref()
                        .map(|json| format!(r#","tokens":{json}"#))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_assistant_{turn}").as_str().into(),
                        session_id: "ses_one".into(),
                        type_: "assistant".into(),
                        seq: assistant_seq,
                        time_created: assistant_seq,
                        time_updated: assistant_seq,
                        data: parse_json(&format!(
                            r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":{assistant_seq},"completed":{assistant_seq}}}{tokens}}}"#,
                            text_of(JsonValue::String(answer.as_str().into()))
                        ))
                        .unwrap(),
                    },
                )?;
            }
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: turns * 2,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn configure_model_limit(configured: &mut Services, model_id: &str, context: i64, output: i64) {
    let mut catalog = (*configured.models.catalog()).clone();
    catalog
        .configure(&[parse_json(&format!(
            r#"{{"providers":{{"openai":{{"models":{{"{model_id}":{{"limit":{{"context":{context},"output":{output}}}}}}}}}}}}}"#
        ))
        .unwrap()])
        .unwrap();
    configured.models.replace(catalog).unwrap();
}

fn test_configuration(content: &str) -> Arc<ycoding_core::resources::config::Configuration> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use ycoding_core::resources::config::{Configuration, LoadOptions, Roots};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "ycoding-compaction-config-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("config/ycoding")).unwrap();
    let configuration = Configuration::load(LoadOptions {
        directory: root.clone(),
        roots: Roots::development(&root).unwrap(),
        project: false,
        file: None,
        content: Some(content.to_string()),
        env: Default::default(),
    })
    .unwrap();
    assert!(
        configuration.diagnostics.is_empty(),
        "{:?}",
        configuration.diagnostics
    );
    Arc::new(configuration)
}

#[compio::test]
async fn provider_reported_input_exceeding_cap_triggers_mandatory_compaction_despite_low_char_estimate()
 {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_turns(
        &store,
        10,
        400,
        Some(r#"{"input":488,"output":120,"reasoning":0,"cache":{"read":651804,"write":368}}"#),
    );
    admit(&service, "Continue").await;
    let (endpoint, requests, server) = scripted_with_helper(vec![(200, sse("Answer"))]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction.context_safety_margin_tokens = 4_096;
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    let (job, _) = w40_job(&store, &recorded);
    assert_eq!(job.trigger.as_str(), Some("mandatory"));
    let compacted = recorded
        .iter()
        .position(|(kind, _)| kind == "session.compaction.ended.2")
        .unwrap();
    let started = recorded
        .iter()
        .position(|(kind, _)| kind == "session.step.started.1")
        .unwrap();
    assert!(compacted < started);

    let through = activated_manifest(&store)
        .summary
        .unwrap()
        .covered_through
        .seq
        .get();
    assert!(
        through >= 6,
        "mandatory compaction must compact a meaningful prefix, got through_sequence={through}"
    );

    let steps = step_bodies(&drain_requests(&requests));
    assert_eq!(steps.len(), 1);
    let step = text_of(steps[0].clone());
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(step.contains("Continue"));
}

async fn held_helper(
    release: async_channel::Receiver<()>,
    reply: String,
) -> (
    String,
    async_channel::Receiver<(bool, String)>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (send, release, reply) = (send.clone(), release.clone(), reply.clone());
            ycoding_core::exec::spawn_local(async move {
                let mut request = Vec::new();
                let (boundary, length) = loop {
                    let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                    let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                    else {
                        continue;
                    };
                    let length = String::from_utf8_lossy(&request[..end])
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    break (end + 4, length);
                };
                while request.len() - boundary < length {
                    let (read, buffer) = stream.read(Vec::with_capacity(4096)).await.unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                }
                let body = String::from_utf8(request[boundary..].to_vec()).unwrap();
                let helper = body.contains("Output exactly one TOON document");
                send.try_send((helper, body.clone())).unwrap();
                let reply = if helper {
                    release.recv().await.unwrap();
                    let through = body
                        .rsplit("up to and including ")
                        .next()
                        .and_then(|rest| rest.split('.').next())
                        .and_then(|digits| digits.parse::<i64>().ok())
                        .unwrap();
                    helper_reply(through)
                } else {
                    reply
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                stream.write_all(response.into_bytes()).await.0.unwrap();
            })
            .detach();
        }
    });
    (address, receive, task)
}

fn reported(text: &str, prompt_tokens: i64) -> String {
    sse(text).replace(
        "\"prompt_tokens\":3",
        &format!("\"prompt_tokens\":{prompt_tokens}"),
    )
}

async fn recorded_event(store: &ycoding_store::Store, kind: &str) {
    within(async {
        while count(&events(store), kind) == 0 {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
}

async fn due_in_the_background(
    store: &ycoding_store::Store,
    release: async_channel::Receiver<()>,
) -> (
    Coordinator,
    async_channel::Receiver<(bool, String)>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let service = Service::new(store.client());
    seed_context(store);
    seed_turns(
        store,
        8,
        400,
        Some(r#"{"input":380000,"output":120,"reasoning":0,"cache":{"read":0,"write":0}}"#),
    );
    admit(&service, "First").await;
    let (endpoint, requests, server) = held_helper(release, reported("Answer", 380_000)).await;
    let mut configured = services(store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    (coordinator, requests, server)
}

async fn next_step(
    requests: &async_channel::Receiver<(bool, String)>,
    helpers: &mut usize,
) -> String {
    loop {
        let (helper, body) = within(requests.recv()).await.unwrap();
        if !helper {
            return body;
        }
        *helpers += 1;
    }
}

#[compio::test]
async fn requests_that_fit_are_sent_and_answered_while_the_background_summary_is_held() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    let (release, held) = async_channel::bounded(1);
    let (coordinator, requests, server) = due_in_the_background(&store, held).await;
    let mut helpers = 0;
    let first = next_step(&requests, &mut helpers).await;
    assert!(!first.contains("<conversation-checkpoint>"));

    admit_as(&service, "msg_second", "Second").await;
    within(coordinator.run(&id)).await.unwrap();
    let second = next_step(&requests, &mut helpers).await;
    assert!(second.contains("Second") && !second.contains("<conversation-checkpoint>"));
    let before = events(&store);
    assert_eq!(count(&before, "session.step.ended.1"), 2);
    assert_eq!(count(&before, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&before, "session.compaction.ended.2"), 0);

    release.send(()).await.unwrap();
    recorded_event(&store, "session.compaction.ended.2").await;
    admit_as(&service, "msg_third", "Third").await;
    within(coordinator.run(&id)).await.unwrap();
    let third = next_step(&requests, &mut helpers).await;
    assert!(third.contains("<conversation-checkpoint>"));
    assert!(third.contains("Second") && third.contains("Third"));
    assert_eq!(helpers, 1);
    let after = events(&store);
    assert_eq!(count(&after, "session.compaction.admitted.2"), 1);
    for input in ["msg_second", "msg_third"] {
        assert_eq!(
            after
                .iter()
                .filter(|(kind, data)| kind == "session.input.promoted.1"
                    && text_of(data.clone()).contains(input))
                .count(),
            1,
            "{input}"
        );
    }
    drop(server);
    coordinator.shutdown().await.unwrap();
}

async fn select_variant(service: &Service) {
    service
        .publish(ycoding_store::session::NewEvent {
            id: "evt_other_variant".into(),
            aggregate_id: "ses_one".into(),
            created: 50,
            type_: "session.model.selected.1".into(),
            data: parse_json(
                r#"{"sessionID":"ses_one","model":{"providerID":"openai","id":"gpt-reasoning","variant":"high"}}"#,
            )
            .unwrap(),
        })
        .await
        .unwrap();
}

#[compio::test]
async fn a_background_summary_is_dropped_when_the_variant_changes_before_it_is_used() {
    let store = support::store();
    let service = Service::new(store.client());
    let (release, held) = async_channel::bounded(1);
    let (coordinator, requests, server) = due_in_the_background(&store, held).await;
    while !within(requests.recv()).await.unwrap().0 {}
    select_variant(&service).await;
    release.send(()).await.unwrap();
    recorded_event(&store, "session.compaction.failed.2").await;
    let recorded = events(&store);
    let (_, failed) = recorded
        .iter()
        .find(|(kind, _)| kind == "session.compaction.failed.2")
        .unwrap();
    assert!(text_of(failed.clone()).contains("superseded"));
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 0);
    assert_eq!(count(&recorded, "session.step.failed.1"), 0);
    drop(server);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_requested_summary_is_rebuilt_when_the_variant_changes_before_it_is_used() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_turns(&store, 8, 400, None);
    select_current(&service, "gpt-reasoning").await;
    let (release, held) = async_channel::bounded(1);
    let (endpoint, requests, server) = held_helper(held, sse("unused")).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let runner = Local::new(configured);
    let mut compacting = std::pin::pin!(within(runner.compact(&id, None)));
    let asked = std::pin::pin!(requests.recv());
    let futures_util::future::Either::Right((asked, _)) =
        futures_util::future::select(&mut compacting, asked).await
    else {
        panic!("the summary ended before its helper was asked")
    };
    assert!(asked.unwrap().0);
    select_variant(&service).await;
    release.send(()).await.unwrap();
    assert_eq!(compacting.await.unwrap().status.as_str(), Some("ended"));
    let summary = activated_manifest(&store).summary.unwrap().text;
    assert!(!summary.to_utf8().unwrap().contains("HELPER-OBJECTIVE-1"));
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.failed.2"), 0);
    drop(server);
}

struct RemovingClock {
    calls: std::sync::atomic::AtomicUsize,
    at: usize,
    store: ycoding_store::Client,
}

impl ycoding_core::session::runner::Clock for RemovingClock {
    fn now(&self) -> i64 {
        if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
            let service = Service::new(self.store.clone());
            std::thread::spawn(move || {
                ycoding_core::exec::build_runtime()
                    .unwrap()
                    .block_on(async move {
                        service
                            .remove(&session::Id::new("ses_one").unwrap())
                            .await
                            .unwrap();
                    });
            })
            .join()
            .unwrap();
        }
        WallClock.now()
    }
    fn sleep(&self, milliseconds: u64) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        WallClock.sleep(milliseconds)
    }
}

#[compio::test]
async fn removing_the_session_at_any_moment_of_a_summary_leaves_no_helper_and_no_marker() {
    let mut removed = 0;
    for at in 1..=12 {
        let store = support::store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        seed_context(&store);
        seed_turns(&store, 8, 400, None);
        select_current(&service, "gpt-reasoning").await;
        let (endpoint, _requests, server) = scripted_with_helper(vec![(200, sse("unused"))]).await;
        let mut configured = services(&store, &endpoint, Default::default(), None);
        configured.compaction = resolve(&[]);
        configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
        configured.clock = Arc::new(RemovingClock {
            calls: Default::default(),
            at,
            store: store.client(),
        });
        let compacted = within(Local::new(configured).compact(&id, None)).await;
        if service.get(&id).unwrap().is_none() {
            removed += 1;
        } else {
            assert_eq!(compacted.unwrap().status.as_str(), Some("ended"), "{at}");
        }
        let snapshot = store.snapshot().unwrap();
        let sessions = snapshot
            .scan::<ycoding_store::session::SessionTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                64,
            )
            .unwrap();
        for row in &sessions {
            let Some(parent) = &row.parent_id else {
                continue;
            };
            assert!(
                sessions.iter().any(|row| row.id == *parent),
                "{at}: {:?} outlived its Session",
                row.id
            );
        }
        if service.get(&id).unwrap().is_none() {
            assert!(
                snapshot
                    .get::<ycoding_store::resources::KvTable>(&ycoding_store::tuple_key(&[
                        ycoding_store::KeyPart::String(&ycoding_store::session::source_key(
                            id.as_lossless(),
                        )),
                    ]))
                    .unwrap()
                    .is_none(),
                "{at}: the source marker outlived its Session"
            );
        }
        drop(server);
    }
    assert!(removed >= 5, "{removed}");
}

fn new_id() -> session_compaction::Id {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    session_compaction::Id::decode(&JsonValue::String(format!("cmp_requested_{next}").into()))
        .unwrap()
}

#[compio::test]
async fn repeated_requests_with_one_id_share_one_summary_and_one_helper_request() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_turns(&store, 8, 400, None);
    select_current(&service, "gpt-reasoning").await;
    let (release, held) = async_channel::bounded(1);
    let (endpoint, requests, server) = held_helper(held, sse("unused")).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let runner = Local::new(configured);
    let request = new_id();
    let mut jobs = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let (_, job) = within(runner.compact_admitted(&id, Some(request.clone())))
            .await
            .unwrap();
        jobs.insert(job.id);
    }
    assert_eq!(jobs.len(), 1);
    assert!(within(requests.recv()).await.unwrap().0);
    release.send(()).await.unwrap();
    recorded_event(&store, "session.compaction.ended.2").await;
    let (_, settled) = within(runner.compact_admitted(&id, Some(request)))
        .await
        .unwrap();
    assert_eq!(settled.status.as_str(), Some("ended"));
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    assert!(requests.try_recv().is_err());
    drop(server);
}

fn copy_session(store: &ycoding_store::Store, owner: &str) {
    let owner = ycoding_schema::LosslessString::from(owner);
    store
        .submit(move |tx| {
            use ycoding_store::{IndexOrder, IndexQuery};
            let from =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
            let suffix = owner.to_utf8().unwrap();
            let rename = |id: &ycoding_schema::LosslessString| {
                format!("{}_{suffix}", id.to_utf8().unwrap())
                    .as_str()
                    .into()
            };
            let mut record = support::record(&suffix);
            record.model = tx
                .get::<ycoding_store::session::SessionTable>(&from)?
                .unwrap()
                .model;
            ycoding_store::session::SessionTable::insert(tx, &record)?;
            for row in tx.index_range::<MessageTable>(
                "session_message_session_seq_idx",
                IndexQuery {
                    lower: std::ops::Bound::Unbounded,
                    upper: std::ops::Bound::Unbounded,
                    prefix: Some(&from),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1_000,
                },
            )? {
                let row = row.record;
                MessageTable::insert(
                    tx,
                    &Message {
                        id: rename(&row.id),
                        session_id: owner.clone(),
                        ..row
                    },
                )?;
            }
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: owner.clone(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: owner.clone(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )?;
            let sequence = tx.get::<SequenceTable>(&from)?.unwrap().seq;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: owner,
                    seq: sequence,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn settled_in(store: &ycoding_store::Store, owner: &str) -> usize {
    let service = Service::new(store.client());
    service
        .compaction_history(&session::Id::new(owner).unwrap())
        .unwrap()
        .completed_count
        .get() as usize
}

#[compio::test]
async fn background_summaries_of_many_sessions_are_limited_and_every_answer_is_still_sent() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_turns(
        &store,
        8,
        400,
        Some(r#"{"input":380000,"output":120,"reasoning":0,"cache":{"read":0,"write":0}}"#),
    );
    let owners = ["ses_a", "ses_b", "ses_c", "ses_d", "ses_e", "ses_f"];
    for owner in owners {
        copy_session(&store, owner);
        admit_in(&service, owner, &format!("msg_first_{owner}"), "First").await;
    }
    let (release, held) = async_channel::unbounded();
    let (endpoint, requests, server) = held_helper(held, reported("Answer", 380_000)).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    for owner in owners {
        within(coordinator.run(&session::Id::new(owner).unwrap()))
            .await
            .unwrap();
    }
    let recorded = all_events(&store);
    assert_eq!(count(&recorded, "session.step.ended.1"), 6);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 4);
    for _ in 0..4 {
        release.send(()).await.unwrap();
    }
    within(async {
        while count(&all_events(&store), "session.compaction.ended.2") < 4 {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    for owner in &owners[4..] {
        assert_eq!(settled_in(&store, owner), 0);
        admit_in(&service, owner, &format!("msg_second_{owner}"), "Second").await;
        within(coordinator.run(&session::Id::new(*owner).unwrap()))
            .await
            .unwrap();
        release.send(()).await.unwrap();
        within(async {
            while settled_in(&store, owner) == 0 {
                ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await;
    }
    assert_eq!(
        count(&all_events(&store), "session.compaction.admitted.2"),
        6
    );
    assert_eq!(count(&all_events(&store), "session.step.failed.1"), 0);
    drop(requests);
    drop(server);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn requested_summaries_of_many_sessions_wait_for_a_free_place() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_turns(&store, 8, 400, None);
    select_current(&service, "gpt-reasoning").await;
    let owners = ["ses_a", "ses_b", "ses_c", "ses_d", "ses_e", "ses_f"];
    for owner in owners {
        copy_session(&store, owner);
    }
    let (release, held) = async_channel::unbounded();
    let (endpoint, requests, server) = held_helper(held, sse("unused")).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let runner = Local::new(configured);
    for owner in owners {
        within(runner.compact_admitted(&session::Id::new(owner).unwrap(), None))
            .await
            .unwrap();
    }
    for _ in 0..4 {
        assert!(within(requests.recv()).await.unwrap().0);
    }
    ycoding_core::exec::sleep(std::time::Duration::from_millis(100)).await;
    assert!(requests.try_recv().is_err());
    assert_eq!(
        count(&all_events(&store), "session.compaction.started.2"),
        4
    );
    for freed in 1..=2 {
        release.send(()).await.unwrap();
        assert!(within(requests.recv()).await.unwrap().0, "{freed}");
    }
    for _ in 0..4 {
        release.send(()).await.unwrap();
    }
    within(async {
        while count(&all_events(&store), "session.compaction.ended.2") < 6 {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(count(&all_events(&store), "session.compaction.failed.2"), 0);
    drop(server);
}

#[compio::test]
async fn requests_beyond_the_limit_leave_nothing_behind_and_accepted_ones_stay_reachable() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_turns(&store, 8, 400, None);
    select_current(&service, "gpt-reasoning").await;
    let (release, held) = async_channel::unbounded();
    let (endpoint, _requests, server) = held_helper(held, sse("unused")).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configured.compaction = resolve(&[]);
    configure_model_limit(&mut configured, "gpt-reasoning", 500_000, 128_000);
    let runner = Local::new(configured);
    let mut accepted = Vec::new();
    let refused = loop {
        let name = format!("ses_wait_{}", accepted.len());
        copy_session(&store, &name);
        let owner = session::Id::new(name.as_str()).unwrap();
        match within(runner.compact_admitted(&owner, None)).await {
            Ok((request, _)) => accepted.push((owner, request)),
            Err(_) => break owner,
        }
        assert!(accepted.len() <= 32);
    };
    assert!(accepted.len() >= 8);
    within(async {
        while count(&all_events(&store), "session.compaction.started.2") == 0 {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    let running = accepted
        .iter()
        .find(|(_, request)| {
            service
                .compaction_job(request)
                .unwrap()
                .is_some_and(|job| job.status.as_str() == Some("running"))
        })
        .unwrap()
        .clone();
    let pending = accepted.last().unwrap().clone();
    let admitted = count(&all_events(&store), "session.compaction.admitted.2");
    assert_eq!(admitted, accepted.len());
    for owner in [&refused, &running.0, &pending.0] {
        let before = service.compaction_pending(owner).await.unwrap();
        for detached in [true, false] {
            let request = new_id();
            let outcome = match detached {
                true => within(runner.compact_admitted(owner, Some(request.clone())))
                    .await
                    .map(drop),
                false => within(runner.compact(owner, Some(request.clone())))
                    .await
                    .map(drop),
            };
            assert!(
                outcome
                    .unwrap_err()
                    .to_string()
                    .contains("Too many Sessions are waiting")
            );
            assert_eq!(
                service.compaction_requested(owner, &request).await.unwrap(),
                None
            );
        }
        assert_eq!(service.compaction_pending(owner).await.unwrap(), before);
    }
    assert_eq!(service.compaction_pending(&refused).await.unwrap(), vec![]);
    for (owner, request) in [&running, &pending] {
        let (same, job) = within(runner.compact_admitted(owner, Some(request.clone())))
            .await
            .unwrap();
        assert_eq!(&same, request);
        assert_eq!(service.compaction_job(request).unwrap().unwrap().id, job.id);
    }
    assert_eq!(
        count(&all_events(&store), "session.compaction.admitted.2"),
        admitted
    );

    let late = accepted
        .iter()
        .chain(&accepted)
        .map(|(owner, _)| (owner.clone(), new_id()))
        .collect::<Vec<_>>();
    let racing =
        futures_util::future::join_all(late.iter().enumerate().map(|(index, (owner, request))| {
            let (runner, release) = (runner.clone(), release.clone());
            async move {
                ycoding_core::exec::sleep(std::time::Duration::from_millis(index as u64)).await;
                release.send(()).await.unwrap();
                runner
                    .compact_admitted(owner, Some(request.clone()))
                    .await
                    .is_ok()
            }
        }));
    let outcomes = within(racing).await;
    for _ in 0..200 {
        release.send(()).await.unwrap();
    }
    within(async {
        for (owner, _) in &accepted {
            while !service.compaction_pending(owner).await.unwrap().is_empty() {
                ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
    })
    .await;
    for ((owner, request), taken) in late.iter().zip(outcomes) {
        let job = service.compaction_requested(owner, request).await.unwrap();
        assert_eq!(job.is_some(), taken);
        assert!(job.is_none_or(|job| matches!(job.status.as_str(), Some("ended" | "failed"))));
    }
    for (owner, request) in &accepted {
        let job = service.compaction_requested(owner, request).await.unwrap();
        assert_eq!(job.unwrap().status.as_str(), Some("ended"));
    }
    let after = within(runner.compact(&refused, None)).await.unwrap();
    assert_eq!(after.status.as_str(), Some("ended"));
    drop(server);
}

fn seed_small(store: &ycoding_store::Store, count: i64) {
    for first in (3..count).step_by(4_096) {
        store
            .submit(move |tx| {
                let last = (first + 4_096).min(count);
                for seq in first..last {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_small_{seq}").as_str().into(),
                            session_id: "ses_one".into(),
                            type_: "synthetic".into(),
                            seq,
                            time_created: seq,
                            time_updated: seq,
                            data: parse_json(&format!(
                                r#"{{"text":"n","time":{{"created":{seq}}}}}"#
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                SequenceTable::put(
                    tx,
                    &Sequence {
                        aggregate_id: "ses_one".into(),
                        seq: last - 1,
                        owner_id: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }
}

#[compio::test]
async fn a_history_of_too_many_messages_is_summarized_or_refused_on_every_route_and_never_cut() {
    const CHAT: &str = "@ycoding-ai/ai/providers/openai-compatible";
    const RESPONSES: &str = "@ycoding-ai/ai/providers/openai";
    for (package, window, summary) in [
        (CHAT, 1_000_000, true),
        (CHAT, 1_000_000, false),
        (RESPONSES, 1_000_000, false),
        (RESPONSES, 12_000, false),
    ] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_history(&store, "earlier answer".into());
        seed_small(&store, 66_000);
        admit(&service, "Answer the prompt").await;
        let (endpoint, requests, server) = scripted_with_helper(match summary {
            true => vec![(200, sse("Answer"))],
            false => vec![],
        })
        .await;
        let mut configured = services(&store, &endpoint, Default::default(), None);
        let mut catalog = (*configured.models.catalog()).clone();
        catalog
            .configure(&[parse_json(&format!(
                r#"{{"providers":{{"openai":{{"package":"{package}"}}}}}}"#
            ))
            .unwrap()])
            .unwrap();
        configured.models.replace(catalog).unwrap();
        configure_model_limit(&mut configured, "gpt-reasoning", window, 2_000);
        configured.compaction = resolve(&[Info {
            max_manifest_bytes: (!summary).then_some(1),
            ..Info::default()
        }]);
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        let outcome = ycoding_core::exec::timeout(
            std::time::Duration::from_secs(180),
            coordinator.run(&session::Id::new("ses_one").unwrap()),
        )
        .await;
        let outcome = outcome.unwrap();
        assert_eq!(outcome.is_ok(), summary, "{package}: {outcome:?}");
        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
        if summary {
            let steps = step_bodies(&drain_requests(&requests));
            assert_eq!(steps.len(), 1);
            let body = ycoding_schema::stringify_json(&steps[0]);
            assert!(body.contains("<conversation-checkpoint>"));
            assert!(body.contains("Answer the prompt"));
        } else {
            let failed = recorded
                .iter()
                .find(|(name, _)| name == "session.step.failed.1")
                .map(|(_, data)| text_of(data.clone()))
                .unwrap();
            assert!(failed.contains("context.limit"), "{failed}");
            assert!(failed.contains("too large to load"), "{failed}");
        }
        within(server).await.unwrap();
        assert!(requests.try_recv().is_err());
        assert_eq!(stored(&store, "msg_small_3").seq, 3);
        assert_eq!(stored(&store, "msg_small_65999").seq, 65_999);
        coordinator.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn a_requested_summary_that_cannot_start_is_settled_and_leaves_the_session_free() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    seed_context(&store);
    seed_history(&store, "older answer. ".repeat(3000));
    select_current(&service, "gpt-reasoning").await;
    let request = new_id();
    let pending = service
        .compaction_request(
            AdmitInput {
                id: Some(request.clone()),
                trigger: session_compaction::Trigger::Manual,
                ..through("msg_old_assistant", 2)
            },
            false,
            1,
        )
        .await
        .unwrap();
    assert_eq!(pending.status.as_str(), Some("pending"));
    let revert = |kind: &str, now: i64, extra: &str| ycoding_store::session::NewEvent {
        id: format!("evt_revert_{now}").as_str().into(),
        aggregate_id: "ses_one".into(),
        created: now,
        type_: format!("session.revert.{kind}.1").as_str().into(),
        data: parse_json(&format!(r#"{{"sessionID":"ses_one"{extra}}}"#)).unwrap(),
    };
    service
        .publish(revert(
            "staged",
            60,
            r#","revert":{"messageID":"msg_old_user"}"#,
        ))
        .await
        .unwrap();
    let (endpoint, requests, server) = server(vec![helper_reply(3)]).await;
    let runner = local(&store, &endpoint);
    assert!(
        within(runner.compact(&id, Some(request.clone())))
            .await
            .is_err()
    );
    let job = || service.compaction_job(&request).unwrap().unwrap();
    assert_eq!(job().status.as_str(), Some("failed"));
    assert_eq!(
        job().error_code.as_ref().and_then(|code| code.as_str()),
        Some("cancelled")
    );
    let again = within(runner.compact(&id, Some(request.clone())))
        .await
        .unwrap();
    assert_eq!(again, job());
    assert!(requests.try_recv().is_err());
    assert_eq!(service.compaction_pending(&id).await.unwrap(), vec![]);

    service.publish(revert("cleared", 61, "")).await.unwrap();
    let after = within(runner.compact(&id, None)).await.unwrap();
    assert_eq!(after.status.as_str(), Some("ended"));
    within(server).await.unwrap();
    assert_eq!(count(&events(&store), "session.compaction.failed.2"), 1);
}

#[compio::test]
async fn a_requested_summary_ends_before_whatever_the_session_is_still_answering() {
    let tool = |state: &str| {
        format!(
            r#"{{"type":"tool","id":"call_1","name":"read","state":{state},"time":{{"created":1}}}}"#
        )
    };
    let finished = tool(r#"{"status":"completed","input":{},"content":[],"structured":{}}"#);
    let running = tool(r#"{"status":"running","input":{},"structured":{},"content":[]}"#);
    let assistant = |content: &str, completed: bool| {
        let completed = if completed { r#","completed":5"# } else { "" };
        format!(
            r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{content}],"time":{{"created":4{completed}}}}}"#
        )
    };
    let words = format!(
        r#"{{"type":"text","text":"{}"}}"#,
        "earlier detail ".repeat(400)
    );
    let row = |kind: char| match kind {
        'u' => (
            "user",
            r#"{"text":"Question","time":{"created":1,"consumed":1}}"#.to_string(),
        ),
        'a' => ("assistant", assistant(&words, true)),
        't' => ("assistant", assistant(&finished, true)),
        'r' => ("assistant", assistant(&running, true)),
        'o' => ("assistant", assistant(&words, false)),
        's' => (
            "synthetic",
            r#"{"text":"Note","time":{"created":1}}"#.to_string(),
        ),
        other => panic!("{other}"),
    };
    for (history, expected) in [
        ("uaua", Some(4)),
        ("uau", Some(2)),
        ("uaus", Some(2)),
        ("uas", Some(3)),
        ("uauao", Some(2)),
        ("uaur", Some(2)),
        ("uauto", Some(2)),
        ("uaut", Some(4)),
        ("uao", Some(2)),
        ("u", None),
        ("uo", None),
    ] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        let rows = history.chars().map(row).collect::<Vec<_>>();
        store
            .submit(move |tx| {
                let length = rows.len() as i64;
                for (seq, (kind, data)) in (1..).zip(rows) {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{seq}").as_str().into(),
                            session_id: "ses_one".into(),
                            type_: kind.into(),
                            seq,
                            time_created: seq,
                            time_updated: seq,
                            data: parse_json(&data).unwrap(),
                        },
                    )?;
                }
                let key =
                    ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
                let mut owner = tx
                    .get::<ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                owner.model = Some(ycoding_store::session::Document::new(
                    parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
                )?);
                ycoding_store::session::SessionTable::put(tx, &owner)?;
                SequenceTable::put(
                    tx,
                    &Sequence {
                        aggregate_id: "ses_one".into(),
                        seq: length,
                        owner_id: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let result = within(
            local(&store, "http://127.0.0.1:1")
                .compact(&session::Id::new("ses_one").unwrap(), None),
        )
        .await;
        assert_eq!(
            admitted_boundaries(&store, &service)
                .into_iter()
                .map(|(_, seq)| seq)
                .collect::<Vec<_>>(),
            Vec::from_iter(expected),
            "{history}: {result:?}"
        );
    }
}

#[compio::test]
async fn an_unset_output_limit_is_lowered_to_what_the_window_has_left() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    admit(&service, &"first request text. ".repeat(350)).await;
    let (endpoint, requests, server) = server(vec![sse("Answer")]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configure_model_limit(&mut configured, "gpt-reasoning", 20_000, 19_500);
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    within(coordinator.run(&session::Id::new("ses_one").unwrap()))
        .await
        .unwrap();
    let request = within(requests.recv()).await.unwrap();
    within(server).await.unwrap();
    let JsonValue::Object(request) = request else {
        panic!("a request is an object")
    };
    let Some(JsonValue::Number(limit)) = request.get(&"max_tokens".into()) else {
        panic!("the request names its output limit")
    };
    assert!((10_000.0..19_000.0).contains(limit), "{limit}");
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_request_over_the_limit_joins_the_running_summary_and_is_sent_once_it_fits() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    let (release, held) = async_channel::bounded(1);
    let (coordinator, requests, server) = due_in_the_background(&store, held).await;
    let mut helpers = 0;
    next_step(&requests, &mut helpers).await;

    let paste = "pasted line. ".repeat(40_000);
    admit_as(&service, "msg_paste", &paste).await;
    let running = coordinator.run(&id);
    let mut running = std::pin::pin!(within(running));
    assert!(futures_util::poll!(&mut running).is_pending());
    release.send(()).await.unwrap();
    running.await.unwrap();
    let step = next_step(&requests, &mut helpers).await;
    assert!(step.contains("<conversation-checkpoint>"));
    assert!(step.contains(&paste));
    assert_eq!(helpers, 1);
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
    assert_eq!(count(&recorded, "session.step.failed.1"), 0);
    drop(server);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn provider_overflow_on_multi_turn_history_compacts_meaningful_prefix_and_single_turn_compacts_completed_steps()
 {
    {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_turns(&store, 6, 400, None);
        admit(&service, "Continue multi-turn").await;
        let (endpoint, requests, server) =
            scripted_with_helper(vec![overflow(), (200, sse("Answer"))]).await;
        let mut configured = services(&store, &endpoint, Default::default(), None);
        configure_model_limit(&mut configured, "gpt-reasoning", 20_000, 2_000);
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        let id = session::Id::new("ses_one").unwrap();
        within(coordinator.run(&id)).await.unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();

        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
        let through = activated_manifest(&store)
            .summary
            .unwrap()
            .covered_through
            .seq
            .get();
        assert!(
            through >= 4,
            "multi-turn overflow must compact beyond seq 1/2, got through_sequence={through}"
        );

        let steps = step_bodies(&drain_requests(&requests));
        assert_eq!(steps.len(), 2);
        let first = text_of(steps[0].clone());
        let retried = text_of(steps[1].clone());
        assert!(retried.contains("<conversation-checkpoint>"));
        assert!(retried.contains("Continue multi-turn"));
        assert!(retried.len() < first.len());
    }

    {
        let store = support::store();
        seed_context(&store);
        store
            .submit(|tx| {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: "msg_turn_user".into(),
                        session_id: "ses_one".into(),
                        type_: "user".into(),
                        seq: 1,
                        time_created: 1,
                        time_updated: 1,
                        data: parse_json(
                            r#"{"text":"Investigate and fix the single-turn task","time":{"created":1,"consumed":1}}"#,
                        )
                        .unwrap(),
                    },
                )?;
                for step_index in 1..=3_i64 {
                    let seq = step_index + 1;
                    let output = format!("step {step_index} tool output detail. ").repeat(150);
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_tool_step_{step_index}").as_str().into(),
                            session_id: "ses_one".into(),
                            type_: "assistant".into(),
                            seq,
                            time_created: seq,
                            time_updated: seq,
                            data: parse_json(&format!(
                                r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt-reasoning"}},"content":[{{"type":"tool","id":"call_step_{step_index}","name":"read","time":{{"created":{seq},"completed":{seq}}},"state":{{"status":"completed","input":{{"path":"src/step_{step_index}.rs"}},"structured":{{}},"content":[{{"type":"text","text":{}}}]}}}}],"finish":"tool-calls","time":{{"created":{seq},"completed":{seq}}}}}"#,
                                text_of(JsonValue::String(output.as_str().into()))
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                SequenceTable::put(
                    tx,
                    &Sequence {
                        aggregate_id: "ses_one".into(),
                        seq: 4,
                        owner_id: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let (endpoint, requests, server) =
            scripted_with_helper(vec![overflow(), (200, sse("Answer"))]).await;
        let mut configured = services(&store, &endpoint, Default::default(), None);
        configure_model_limit(&mut configured, "gpt-reasoning", 20_000, 2_000);
        let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
        let id = session::Id::new("ses_one").unwrap();
        within(coordinator.run(&id)).await.unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();

        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
        let through = activated_manifest(&store)
            .summary
            .unwrap()
            .covered_through
            .seq
            .get();
        assert!(
            through >= 2,
            "single-turn overflow must compact completed steps, got through_sequence={through}"
        );

        let steps = step_bodies(&drain_requests(&requests));
        assert_eq!(steps.len(), 2);
        let first = text_of(steps[0].clone());
        let retried = text_of(steps[1].clone());
        assert!(retried.contains("<conversation-checkpoint>"));
        assert!(retried.len() < first.len());
    }
}

#[compio::test]
async fn fallback_model_with_prior_history_skips_over_cap_candidate_without_compacting() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(350));
    admit(&service, "Answer after quota fallback").await;
    let quota = (
        429,
        r#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#
            .to_string(),
    );
    let (endpoint, requests, server) =
        scripted_with_helper(vec![quota, (200, sse("Answer"))]).await;
    let mut configured = services(&store, &endpoint, Default::default(), None);
    configure_model_limit(&mut configured, "gpt-reasoning", 50_000, 100);
    configure_model_limit(&mut configured, "gpt-helper", 50_000, 2_000);
    configure_model_limit(&mut configured, "gpt-tiny", 2_500, 100);
    configured.configuration = Some(test_configuration(
        r#"{"model_fallbacks":{"openai/gpt-reasoning":["openai/gpt-tiny","openai/gpt-helper"]}}"#,
    ));
    let coordinator = Coordinator::new(Arc::new(Local::new(configured)));
    let id = session::Id::new("ses_one").unwrap();
    within(coordinator.run(&id)).await.unwrap();
    within(server).await.unwrap();
    coordinator.shutdown().await.unwrap();

    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 0);
    assert_eq!(count(&recorded, "session.step.ended.1"), 1);

    let steps = step_bodies(&drain_requests(&requests));
    let models = steps
        .iter()
        .map(|body| wire_field(body, "model"))
        .collect::<Vec<_>>();
    assert_eq!(models, ["gpt-reasoning", "gpt-helper"]);

    let reroutes = recorded
        .iter()
        .filter(|(kind, _)| kind == "session.step.rerouted.1")
        .map(|(_, data)| {
            let JsonValue::Object(object) = data else {
                panic!("reroute event is not an object")
            };
            let model = match object.get(&"model".into()) {
                Some(JsonValue::Object(model)) => match model.get(&"id".into()) {
                    Some(JsonValue::String(id)) => id.to_utf8().unwrap(),
                    other => panic!("unexpected reroute model id: {other:?}"),
                },
                other => panic!("unexpected reroute model: {other:?}"),
            };
            let error = match object.get(&"error".into()) {
                Some(JsonValue::Object(error)) => match error.get(&"type".into()) {
                    Some(JsonValue::String(kind)) => kind.to_utf8().unwrap(),
                    other => panic!("unexpected reroute error type: {other:?}"),
                },
                other => panic!("unexpected reroute error: {other:?}"),
            };
            (model, error)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reroutes,
        [
            ("gpt-tiny".to_string(), "provider.quota".to_string()),
            ("gpt-helper".to_string(), "context.limit".to_string()),
        ]
    );
}

#[compio::test]
async fn a_mandatory_compaction_that_fails_non_deterministically_ends_the_gate_without_readmitting()
{
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(
        &store,
        format!(
            "OLD-HISTORY-MARKER {}",
            "earlier answer detail. ".repeat(1_200)
        ),
    );
    admit(&service, "Answer the prompt").await;
    let client = store.client();
    let bumped = AtomicBool::new(false);
    let advance_revision = move || {
        if bumped.swap(true, Ordering::SeqCst) {
            return;
        }
        client
            .submit(|tx| {
                RevisionTable::insert(
                    tx,
                    &Revision {
                        session_id: "ses_one".into(),
                        revision: 1,
                        parent_revision: Some(0),
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activation_event_id: None,
                        activation_sequence: None,
                        time_created: 0,
                    },
                )?;
                ContextStateTable::put(
                    tx,
                    &ContextState {
                        session_id: "ses_one".into(),
                        status: "active".into(),
                        revision: 1,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activated_event_id: None,
                        time_activated: None,
                        error_code: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    };
    let (endpoint, _requests, _server) = scripted_with(
        (0..3).map(|_| (200, helper_reply(2))).collect(),
        move || {
            advance_revision();
            std::future::ready(())
        },
    )
    .await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.failed.2"), 1);
    assert_eq!(count(&recorded, "session.compaction.ended.2"), 0);
    let failed = recorded
        .iter()
        .find(|(name, _)| name == "session.compaction.failed.2")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(failed.contains("protected_state_changed"), "{failed}");
    assert_context_limit_failure(&store);
    coordinator.shutdown().await.unwrap();
}

fn unlisted_local(store: &ycoding_store::Store, endpoint: &str) -> Local {
    let mut catalog = Catalog::new(Vec::new());
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"name":"OpenAI","package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}},"models":{{"gpt-reasoning":{{"name":"Unlisted","capabilities":{{"tools":true}}}}}}}}}}}}"#)).unwrap()]).unwrap();
    let mut services = services(store, endpoint, Default::default(), None);
    services.models = Arc::new(model::Resolver::new(catalog));
    Local::new(services)
}

#[compio::test]
async fn compacting_a_model_without_a_limit_says_to_set_limit_context() {
    let store = support::store();
    seed_context(&store);
    seed_history(&store, "earlier answer detail.".into());
    let refused = unlisted_local(&store, "http://127.0.0.1:1")
        .compact(&session::Id::new("ses_one").unwrap(), None)
        .await;
    assert!(
        matches!(&refused, Err(IngressError::Compaction(error)) if error.to_string().contains("limit.context")),
        "{refused:?}"
    );
    assert_eq!(count(&events(&store), "session.compaction.admitted.2"), 0);
}

#[compio::test]
async fn an_overflow_from_a_model_without_a_limit_is_not_retried_and_names_limit_context() {
    let store = support::store();
    let service = Service::new(store.client());
    seed_context(&store);
    seed_history(&store, "earlier answer detail. ".repeat(70));
    admit(&service, &"x".repeat(6_000)).await;
    let (endpoint, requests, server) = scripted(vec![overflow()]).await;
    let coordinator = Coordinator::new(Arc::new(unlisted_local(&store, &endpoint)));
    let outcome = within(coordinator.run(&session::Id::new("ses_one").unwrap())).await;
    assert!(outcome.is_err());
    within(server).await.unwrap();
    within(requests.recv()).await.unwrap();
    assert!(requests.try_recv().is_err());
    let recorded = events(&store);
    assert_eq!(count(&recorded, "session.compaction.admitted.2"), 0);
    assert_eq!(count(&recorded, "session.step.failed.1"), 1);
    let failed = recorded
        .iter()
        .find(|(name, _)| name == "session.step.failed.1")
        .map(|(_, data)| text_of(data.clone()))
        .unwrap();
    assert!(
        failed.contains("maximum context length is 6000 tokens"),
        "{failed}"
    );
    assert!(
        failed.contains("providers.openai.models.gpt-reasoning.limit.context"),
        "{failed}"
    );
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn a_prompt_to_a_missing_agent_says_so_once_and_the_next_agent_is_told_to_start_it() {
    let store = support::store();
    let service = Service::new(store.client());
    let runner = local(&store, "http://127.0.0.1:1");
    let id = session::Id::new("ses_one").unwrap();
    admit(&service, "start the work").await;
    runner.switch_agent(&id, &"gone".into()).await.unwrap();
    let coordinator = Coordinator::new(Arc::new(runner.clone()));
    assert!(within(coordinator.run(&id)).await.is_err());
    assert!(within(coordinator.run(&id)).await.is_err());
    let failed = events(&store)
        .into_iter()
        .filter(|(type_, _)| type_ == "session.step.failed.1")
        .map(|(_, data)| ycoding_schema::stringify_json(&data))
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].contains("gone") && failed[0].contains("Choose another agent"),
        "{failed:?}"
    );
    assert!(runner.switch_agent(&id, &"build".into()).await.unwrap());
    assert!(!runner.switch_agent(&id, &"build".into()).await.unwrap());
}

struct HistoryJudge {
    ranks: bool,
    asked: std::sync::Mutex<Vec<String>>,
}

impl ycoding_core::resources::decision::engine::EngineBackend for HistoryJudge {
    fn evaluate(
        &self,
        call: ycoding_core::resources::decision::engine::BackendCall,
    ) -> ycoding_core::resources::decision::engine::BackendFuture {
        let input = ycoding_schema::stringify_json(&call.input);
        let count = input.matches(r#""excerpt":"#).count();
        self.asked.lock().unwrap().push(input);
        let order = (0..count)
            .rev()
            .map(|id| id.to_string())
            .collect::<Vec<_>>();
        let output = self.ranks.then(|| {
            parse_json(
                &serde_json::json!({"response":{"answers":[{"name":"history","type":"ranking","answer":null,"choice":null,"score":null,"text":null,"confidence":0.95,"ranking":order}]}})
                    .to_string(),
            )
            .unwrap()
        });
        Box::pin(async move {
            Ok(ycoding_core::resources::decision::engine::BackendResponse {
                output: output.ok_or(ycoding_core::resources::decision::Error::ProviderFailed)?,
                model: None,
                usage: None,
                usage_complete: true,
                cached: false,
                validation_failures: 0,
            })
        })
    }
}

#[compio::test]
async fn a_long_history_is_ranked_once_so_the_summary_reads_the_needed_part_whole() {
    let whole = format!("answer: {}", "detail ".repeat(400).trim_end());
    let mut read = Vec::new();
    for ranks in [true, false] {
        let store = support::store();
        let service = Service::new(store.client());
        seed_context(&store);
        seed_turns(&store, 16, 400, None);
        admit(&service, "Continue with turn 13").await;
        let (endpoint, requests, server) = scripted_with_helper(vec![(200, sse("Answer"))]).await;
        let judge = Arc::new(HistoryJudge {
            ranks,
            asked: Default::default(),
        });
        let home = std::env::temp_dir().join(format!(
            "ycoding-history-rank-{}-{ranks}",
            std::process::id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let context = ycoding_core::session::recall::Context {
            memory: Arc::new(
                ycoding_core::resources::memory::Service::new(
                    ycoding_core::resources::memory::Options {
                        home: home.clone(),
                        data: home.join("data"),
                        directory: home.clone(),
                        repository: None,
                        limits: Default::default(),
                    },
                )
                .unwrap(),
            ),
            permissions: ycoding_core::tools::policy::permissions::Permissions::new(
                ycoding_core::tools::policy::Authority {
                    store: store.client(),
                    agents: Arc::new(|_| Some(("build".into(), Default::default()))),
                },
                ycoding_schema::project_id::ProjectId::new("prj_one").unwrap(),
                Arc::new(|_| Ok(())),
            ),
            ranking: Some(
                ycoding_core::resources::decision::engine::DecisionEngine::with_backend(
                    judge.clone(),
                ),
            ),
        };
        let mut configured = services(&store, &endpoint, Default::default(), None);
        configured.compaction.max_internal_passes = 1;
        configured.compaction.keep_recent_messages = 2;
        let coordinator = Coordinator::new(Arc::new(Local::new(configured).with_recall(context)));
        within(coordinator.run(&session::Id::new("ses_one").unwrap()))
            .await
            .unwrap();
        within(server).await.unwrap();
        coordinator.shutdown().await.unwrap();

        let recorded = events(&store);
        assert_eq!(count(&recorded, "session.compaction.ended.2"), 1);
        assert_eq!(count(&recorded, "session.step.started.1"), 1);
        let asked = judge
            .asked
            .lock()
            .unwrap()
            .iter()
            .filter(|input| input.contains("groupsOldestFirst"))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("latestRequest"));
        let bodies = drain_requests(&requests);
        let helper = bodies
            .iter()
            .map(|body| text_of(body.clone()))
            .filter(|body| body.contains("Output exactly one TOON document"))
            .collect::<Vec<_>>();
        assert_eq!(helper.len(), 1);
        assert_eq!(step_bodies(&bodies).len(), 1);
        read.push(
            (0..16)
                .filter(|turn| helper[0].contains(&format!("Turn {turn} {whole}")))
                .collect::<Vec<_>>(),
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
    let (ranked, usual) = (&read[0], &read[1]);
    assert!(usual.contains(&0), "{usual:?}");
    assert!(!ranked.contains(&0), "{ranked:?}");
    assert!(
        ranked.iter().max() > usual.iter().max(),
        "{ranked:?} {usual:?}"
    );
}
