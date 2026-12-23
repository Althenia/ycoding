use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use std::sync::Arc;
use ycoding_ai::route::Executor;
use ycoding_core::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{pending, store::Service, title},
    tools::{
        code_mode::Cancellation,
        policy::helper::{self, Models, TitleMode},
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, ObjectEncoder, parse_json, session, session_message, session_pending,
    stringify_json,
};

#[path = "session_support/mod.rs"]
mod support;
#[path = "session_support/untitled.rs"]
mod untitled;

const PROMPT: &str = "Fix failing build";

struct World {
    store: ycoding_store::Store,
    sessions: Service,
    title: title::Service,
    requests: async_channel::Receiver<JsonValue>,
    server: ycoding_core::exec::TaskHandle<()>,
}

async fn scripted(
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
        for (status, reply) in replies {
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
            let body =
                parse_json(std::str::from_utf8(&request[boundary..boundary + length]).unwrap())
                    .unwrap();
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

fn stream(text: &str, finish: &str) -> (u16, String) {
    (
        200,
        format!(
            "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"{finish}\"}}],\"usage\":{{\"prompt_tokens\":3,\"completion_tokens\":2}}}}\n\ndata: [DONE]\n\n",
            stringify_json(&JsonValue::String(text.into()))
        ),
    )
}

fn text(text: &str) -> (u16, String) {
    stream(text, "stop")
}

fn rejected() -> (u16, String) {
    (
        400,
        r#"{"error":{"message":"rejected","type":"invalid_request_error"}}"#.into(),
    )
}

async fn world(reply: (u16, String)) -> World {
    let mut title_agent = agent::empty("title".into());
    title_agent.hidden = true;
    title_agent.system = Some("Generate one title".into());
    world_with(reply, title_agent).await
}

async fn world_with(reply: (u16, String), title_agent: ycoding_schema::agent::Info) -> World {
    let store = support::store();
    untitled::apply(&store, "ses_one");
    let sessions = Service::new(store.client());
    let (endpoint, requests, server) = scripted(vec![reply]).await;
    let source = include_str!("fixtures/model-catalog/models-dev-reasoning.json");
    let mut catalog = Catalog::new(models_dev::normalize(&parse_json(source).unwrap()).unwrap());
    catalog
        .configure(&[parse_json(&format!(
            r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#
        ))
        .unwrap()])
        .unwrap();
    let models = Arc::new(Models {
        standalone: None,
        models: Arc::new(model::Resolver::new(catalog)),
        credentials: credential::Service::new(store.client()),
        auth: Default::default(),
        claude: None,
        store: sessions.clone(),
        settings: helper::Settings {
            title_mode: TitleMode::Model,
            ..Default::default()
        },
    });
    let clock: Arc<dyn ycoding_core::session::runner::Clock> =
        Arc::new(ycoding_core::session::runner::WallClock);
    let generation = ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos());
    let title = title::Service::new(
        sessions.clone(),
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            title_agent,
        ])),
        models,
        Arc::new(Executor::new(Executor::http_client().unwrap())),
        generation,
        clock,
    );
    sessions
        .admit_input(pending::Request {
            id: session_message::Id::new("msg_first").unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &ObjectEncoder::new()
                    .field("type", "user")
                    .field("data", &ObjectEncoder::new().field("text", PROMPT).finish())
                    .field("delivery", "steer")
                    .finish(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_first").unwrap(),
            created: 1,
        })
        .await
        .unwrap();
    sessions
        .promote_steers(&session::Id::new("ses_one").unwrap(), 2)
        .await
        .unwrap();
    World {
        store,
        sessions,
        title,
        requests,
        server,
    }
}

impl World {
    async fn generate(&mut self) -> String {
        self.generate_capturing().await.0
    }

    async fn generate_capturing(&mut self) -> (String, JsonValue) {
        let id = session::Id::new("ses_one").unwrap();
        let info = self.sessions.get(&id).unwrap().unwrap();
        self.title
            .generate_for_first_prompt(&info, &Cancellation::default())
            .await
            .unwrap();
        let body = self.requests.recv().await.unwrap();
        self.requests.try_recv().unwrap_err();
        let titles = self.sessions.get(&id).unwrap().unwrap().title;
        let requests = ycoding_store::resources::requests(
            &self.store.snapshot().unwrap(),
            &"ses_one".into(),
            ycoding_store::IndexOrder::Ascending,
            None,
            100,
        )
        .unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].record.source.as_str(), Some("title"));
        (titles.as_str().unwrap().to_string(), body)
    }

    async fn finish(self) {
        self.server.await.unwrap();
    }
}

async fn retitle(world: &World, title: &'static str) {
    world
        .sessions
        .publish(ycoding_store::session::NewEvent {
            id: "evt_given".into(),
            aggregate_id: "ses_one".into(),
            created: 3,
            type_: "session.renamed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", "ses_one")
                .field("title", title)
                .finish(),
        })
        .await
        .unwrap();
}

fn give(store: &ycoding_store::Store, title: &'static str) {
    store
        .submit(move |tx| {
            let key =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.title = title.into();
            tx.put::<ycoding_store::session::SessionTable>(&row)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn a_title_given_at_creation_survives_the_first_prompt_a_reload_and_a_restart() {
    for given in [
        "Gated release a",
        "New session - notes",
        "Child session - 2026-01-01T00:00:00.000Z",
    ] {
        let world = world(text("Build fix")).await;
        give(&world.store, given);
        let id = session::Id::new("ses_one").unwrap();
        for _restart in 0..2 {
            let sessions = Service::new(world.store.client());
            let info = sessions.get(&id).unwrap().unwrap();
            world
                .title
                .generate_for_first_prompt(&info, &Cancellation::default())
                .await
                .unwrap();
            assert_eq!(
                sessions.get(&id).unwrap().unwrap().title.as_str(),
                Some(given)
            );
        }
        assert!(world.requests.try_recv().is_err(), "{given}");
    }
}

#[compio::test]
async fn an_untitled_session_still_gets_an_automatic_title() {
    let mut world = world(text("Build fix")).await;
    assert_eq!(world.generate().await, "Build fix");
    let id = session::Id::new("ses_one").unwrap();
    assert_eq!(
        Service::new(world.store.client())
            .get(&id)
            .unwrap()
            .unwrap()
            .title
            .as_str(),
        Some("Build fix")
    );
    retitle(&world, "Renamed by the person").await;
    assert_eq!(
        world.sessions.get(&id).unwrap().unwrap().title.as_str(),
        Some("Renamed by the person")
    );
    world.finish().await;
}

#[compio::test]
async fn title_requests_record_latency_only_with_telemetry_consent() {
    for consented in [false, true] {
        let mut world = world(text("Build fix")).await;
        if consented {
            world
                .store
                .submit(|tx| {
                    ycoding_store::resources::ConsentTable::insert(
                        tx,
                        &ycoding_store::resources::Consent {
                            id: 1,
                            enabled: 1,
                            notice_version: 1,
                            decided_at: 1,
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        world.generate().await;
        let requests = ycoding_store::resources::requests(
            &world.store.snapshot().unwrap(),
            &"ses_one".into(),
            ycoding_store::IndexOrder::Ascending,
            None,
            100,
        )
        .unwrap();
        let timing = requests[0]
            .record
            .timing
            .as_ref()
            .unwrap()
            .domain()
            .unwrap();
        assert_eq!(timing.first_output_ms.is_some(), consented, "{consented}");
        assert_eq!(timing.total_ms.is_some(), consented, "{consented}");
        assert_eq!(
            timing.retry_wait_ms.map(|value| value.get()),
            consented.then_some(0),
            "{consented}"
        );
        world.finish().await;
    }
}

#[compio::test]
async fn an_obvious_refusal_first_line_is_replaced_by_the_first_prompt_title() {
    for refusal in [
        "I can't help with that request.",
        "I cannot assist with that.",
        "I\u{2019}m sorry, but I can\u{2019}t help.",
        "Sorry, that is not something I can do",
        "As an AI language model, I cannot answer.",
        "\"I won\u{2019}t do that\"",
        "Unfortunately, I am unable to help.",
        "We decline to answer.",
    ] {
        let mut world = world(text(refusal)).await;
        assert_eq!(world.generate().await, PROMPT, "{refusal}");
        world.finish().await;
    }
}

#[compio::test]
async fn a_content_filter_finish_is_replaced_by_the_first_prompt_title_even_with_text() {
    let mut world = world(stream("Filtered Title", "content_filter")).await;
    assert_eq!(world.generate().await, PROMPT);
    world.finish().await;
}

#[compio::test]
async fn a_provider_failure_is_replaced_by_the_first_prompt_title() {
    let mut world = world(rejected()).await;
    assert_eq!(world.generate().await, PROMPT);
    world.finish().await;
}

#[compio::test]
async fn non_refusing_output_keeps_the_first_nonempty_line_as_the_title() {
    for (reply, expected) in [
        ("  Generated Title\nIgnored line", "Generated Title"),
        ("Generated Title\nI can't help with that", "Generated Title"),
        ("Cannot resolve imports", "Cannot resolve imports"),
        ("Refusal handler fix", "Refusal handler fix"),
        ("Implement cache", "Implement cache"),
    ] {
        let mut world = world(text(reply)).await;
        assert_eq!(world.generate().await, expected, "{reply}");
        world.finish().await;
    }
}

fn system_text(body: &JsonValue) -> String {
    let body: serde_json::Value = serde_json::from_str(&stringify_json(body)).unwrap();
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "system")
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[compio::test]
async fn the_title_request_sends_the_title_prompt_once_in_its_effective_system() {
    let roots = ycoding_core::resources::config::Roots::development(&std::env::temp_dir().join(
        format!("ycoding-session_title-prompts-{}", std::process::id()),
    ))
    .unwrap();
    roots.seed_user_prompts().unwrap();
    let catalog =
        agent::builtin::catalog(&roots, ycoding_schema::session_scope::Scope::Bound).unwrap();
    let builtin = catalog
        .into_iter()
        .find(|agent| agent.id.as_str() == Some("title"))
        .unwrap();
    let mut world = world_with(text("Build fix"), builtin).await;
    let (_, body) = world.generate_capturing().await;
    let system = system_text(&body);
    assert_eq!(
        system.matches(agent::prompts::TITLE.trim()).count(),
        1,
        "{system}"
    );
    world.finish().await;
}
