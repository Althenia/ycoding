#[path = "../support/legacy_lessons.rs"]
mod legacy_lessons;
use super::{RecallHarness, fixture_services, registry, server, support, to_serde};
use serde_json::json;
use std::sync::Arc;
use ycoding_core::{
    harness::{
        Draft, Engine, Event, Events, Ledger, Pending, Reflector, Trigger, engine::Reflection,
    },
    meeting::{
        config::MeetingConfig,
        runtime::review::Query,
        service::{MeetingService, ServiceOptions},
    },
    resources::catalog::{Catalog, models_dev},
    session::{
        analysis::{Analysis, Generator, SYSTEM, analysis_agent},
        run_coordinator::Coordinator,
        runner::{Local, WallClock, harness_hooks::Hooks},
        store::Service,
    },
};
use ycoding_schema::{DomainEncode, parse_json, project, session, stringify_json};

struct NoReflection;
impl Reflector for NoReflection {
    fn request(&self, _: &str, _: &Trigger) -> String {
        panic!("meeting content must not enter reflection")
    }
    fn reflect<'a>(
        &'a self,
        _: &'a session::Id,
        _: &'a str,
        _: String,
    ) -> Pending<'a, Option<Reflection>> {
        panic!("no helper request")
    }
}
impl Events for NoReflection {
    fn emit(&self, _: Event) {
        panic!("no lesson writes")
    }
}

#[compio::test]
async fn inspected_meeting_sources_use_real_harness_without_carrying_private_prompts() {
    const REPLY: &str = r#"data: {"id":"one","choices":[{"index":0,"delta":{"content":"{\"summary\":\"reviewed\",\"findings\":[],\"proposals\":[]}"},"finish_reason":"stop"}]}

data: [DONE]

"#;
    let (endpoint, requests, task) = server(vec![REPLY; 4]).await;
    let store = support::store();
    let tools = registry();
    let (fixture, recall) = RecallHarness::new(&store, &tools).await;
    let mut reviewer = support::record("ses_one");
    reviewer.directory = fixture.root.to_str().unwrap().into();
    reviewer.agent = Some("build".into());
    store
        .submit(move |tx| ycoding_store::session::SessionTable::put(tx, &reviewer))
        .unwrap()
        .await
        .unwrap();
    let directory = fixture.root.join("meeting");
    std::fs::create_dir_all(&directory).unwrap();
    let repository = fixture
        .memory
        .status(ycoding_core::resources::memory::Scope::Repository)
        .unwrap()
        .repository
        .unwrap()
        .id;
    let lesson_directory = fixture
        .root
        .join("data/repositories")
        .join(repository)
        .join("harness");
    let ledger = Arc::new(Ledger::new(&lesson_directory).with_draw(|_, _| false));
    let draft = Draft {
        cue: "API contract".into(),
        lesson: "Validate date boundaries at midnight".into(),
        path: Some("api.json".into()),
        tool: None,
        error: None,
    };
    ledger.record("ses_seed1", &draft).unwrap();
    let lesson = ledger.record("ses_seed2", &draft).unwrap();
    legacy_lessons::previously_active(&lesson_directory);
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "../fixtures/model-catalog/models-dev-reasoning.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    let analysis = Analysis::new(32000);
    let mut services = fixture_services(
        &store,
        catalog,
        vec![
            analysis_agent(),
            ycoding_core::resources::agent::empty("build".into()),
        ],
        tools,
        Arc::new(WallClock),
        vec![],
    );
    services.location.directory =
        ycoding_schema::schema::AbsolutePath::new(fixture.root.to_str().unwrap()).unwrap();
    services.configuration = Some(super::stateless_config_with(
        r#"{"harness":{"enabled":true}}"#,
    ));
    services.analysis = Some(analysis.clone());
    let location = services.location.clone();
    let runner = Local::new(services).with_recall(recall);
    assert!(runner.install_harness(Hooks::new(Engine::new(
        ledger.clone(),
        Arc::new(NoReflection),
        Arc::new(NoReflection)
    ))));
    let coordinator = Coordinator::new(Arc::new(runner));
    let sessions = Service::new(store.client());
    let generator = Arc::new(Generator::new(
        sessions.clone(),
        coordinator.clone(),
        analysis.clone(),
        location,
        project::Id::new("prj_one").unwrap(),
        None,
    ));
    let sid = generator.create_session(None).await.unwrap();
    let mut options = ServiceOptions::new(
        directory,
        MeetingConfig::parse(&json!({})).unwrap(),
        Arc::new(|_, _| Box::pin(async { panic!("use the private session") })),
    );
    options.analysis = Some(analysis);
    options.generator = Some(generator.clone());
    let service = MeetingService::start(options).await.unwrap();
    let runtime = service.runtime();
    let db = runtime.database();
    db.create_meeting("meeting", "Review", &sid).await.unwrap();
    db.put_segment(&json!({"id":"one","meetingID":"meeting","sequence":1,"source":"remote","speakerID":"unknown","startMs":3,"endMs":1000,"rawText":"Private note: read api.json", "text":"Private note: read api.json", "state":"final","model":"test","createdAt":"2026-10-12T00:00:00.000Z"})).await.unwrap();
    let mut wires = vec![];
    for (n, path) in ["test.rs", "api.json", "other.rs"].into_iter().enumerate() {
        let page = db
            .review(Query {
                meeting: Some("meeting".into()),
                limit: 1,
                search: String::new(),
                cursor: None,
                segment: None,
                finding: None,
            })
            .await
            .unwrap();
        let source = json!({"server":"project","id":format!("r{n}"),"target":format!("{path}#L1-L1"),"revision":"1","content":"synthetic input","retrievedAt":"2026-01-01T00:00:00Z"});
        runtime
            .analyze_project(
                "meeting",
                &page.cards[0].revision,
                Some(format!("only-request-{n}")),
                Some(session::Id::new("ses_one").unwrap()),
                vec![source],
            )
            .await
            .unwrap();
        wires.push(to_serde(&requests.recv().await.unwrap()));
    }
    generator
        .generate(&sid, "independent private question")
        .await
        .unwrap();
    wires.push(to_serde(&requests.recv().await.unwrap()));
    for (n, wire) in wires.iter().enumerate() {
        let messages = wire["messages"].as_array().unwrap();
        assert_eq!(messages[0], json!({"role":"system","content":SYSTEM}));
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(
            wire.to_string().contains(&draft.lesson),
            n == 1,
            "lesson on request {n}"
        );
        assert_eq!(messages.len(), if n == 1 { 3 } else { 2 });
        assert!(wire.get("tools").is_none());
        assert_eq!(
            wire.get("prompt_cache_key"),
            wires[0].get("prompt_cache_key")
        );
        assert!(
            !wire
                .to_string()
                .contains("renderer fixture shares one backend harness")
        );
        for i in 0..3 {
            assert_eq!(
                wire.to_string().contains(&format!("only-request-{i}")),
                i == n
            );
        }
    }
    let receipts = sessions
        .log(&session::Id::new(sid).unwrap(), None, 512)
        .unwrap()
        .events
        .into_iter()
        .filter(|e| e.event.0.event_type.as_str() == Some("session.recall.recorded"))
        .map(|e| stringify_json(&e.event.0.data.encode()))
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 3);
    assert!(receipts[0].contains("no_match") && receipts[2].contains("no_match"));
    assert!(receipts[1].contains(&format!("harness:{lesson}")) && receipts[1].contains("injected"));
    assert!(receipts.iter().all(|r| !r.contains("Private note")));
    assert_eq!(ledger.lessons().unwrap().len(), 1);
    let comparison = ledger.comparison().unwrap();
    assert_eq!(
        (
            comparison.eligible,
            comparison.offered.confirmed,
            comparison.offered.delivered
        ),
        (1, 1, 1)
    );
    task.await.unwrap();
    service.shutdown().await.unwrap();
    coordinator.shutdown().await.unwrap();
    fixture.cleanup();
}
