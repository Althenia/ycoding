pub mod provider_selection_support;
#[path = "../../ai/tests/provider_contract_support/replay.rs"]
mod replay;

use provider_selection_support::{ClockControl, Root};
use replay::{Replay, Reply};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    meeting::{
        BoxFuture,
        config::{KnowledgeBinding, MeetingConfig},
        intelligence::{Generate, Intelligence, Mcp, McpResult, McpTool, Settings},
        runtime::{
            MeetingRuntime, RuntimeOptions,
            review::{Query, Revision, revision},
        },
        service::{MeetingService, ServiceOptions},
        store::MeetingDatabase,
    },
    resources::{agent, credential, domain_state::DomainState, model},
    session::{
        analysis::{Analysis, Generator, analysis_agent},
        run_coordinator::Coordinator,
        runner::Local,
        skill::{InstructionsFuture, Resolver, SkillsFuture},
        store::Service,
    },
};
use ycoding_schema::{DomainDecode, parse_json, project, skill};

async fn seed(db: &MeetingDatabase, session: &str) {
    db.create_meeting("review", "API contract", session)
        .await
        .unwrap();
    db.put_segment(&json!({
        "id":"speech", "meetingID":"review", "sequence":1, "source":"remote",
        "speakerID":"unknown", "startMs":300, "endMs":700, "rawText":"ไม่บังคับ data_date",
        "text":"ไม่บังคับ data_date", "state":"final", "model":"synthetic",
        "createdAt":"2026-10-12T00:00:00.000Z"
    }))
    .await
    .unwrap();
}

async fn analyze(
    runtime: &MeetingRuntime,
    question: &str,
    sources: Vec<Value>,
) -> Result<(), String> {
    let page = runtime
        .database()
        .review(Query {
            meeting: Some("review".into()),
            search: String::new(),
            cursor: None,
            limit: 5,
            segment: None,
            finding: None,
        })
        .await
        .unwrap();
    runtime
        .analyze_project(
            "review",
            &page.cards[0].revision,
            Some(question.into()),
            None,
            sources,
        )
        .await
}

fn source(id: &str, revision: &str, second: u8) -> Value {
    json!({"id": id, "server":"project", "target":format!("{id}.rs#L1-L1"),
        "revision":revision, "content":format!("{id} at {revision}"),
        "retrievedAt":format!("2026-10-12T00:00:{second:02}.000Z")})
}

async fn runtime(root: &Root, generate: Generate) -> Arc<MeetingRuntime> {
    MeetingRuntime::new(RuntimeOptions {
        directory: root.path().to_owned(),
        database: MeetingDatabase::open(&root.path().join("meetings.redb")).unwrap(),
        config: MeetingConfig::defaults().unwrap(),
        create_session: Arc::new(|_, _| Box::pin(async { panic!("use the existing meeting") })),
        provider_factory: None,
        heartbeat_timeout: Duration::from_secs(15),
        generate: Some(generate),
        mcp: None,
    })
    .await
    .unwrap()
}

#[compio::test]
async fn a_repeated_finding_keeps_the_review_and_work_link_but_changed_evidence_requires_confirmation()
 {
    let root = Root::new("linked-review");
    let calls = Arc::new(AtomicUsize::new(0));
    let generate: Generate = {
        let calls = calls.clone();
        Arc::new(move |_, prompt| {
            calls.fetch_add(1, Ordering::SeqCst);
            let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
            let ids = input["knowledge"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| &s["id"])
                .collect::<Vec<_>>();
            let result = json!({"summary":"Review API", "findings":[{
                "kind":"task", "summary":"Check data_date", "sourceSegmentIds":["speech"],
                "sourceIds":ids, "acceptance":"Accept an omitted date", "confidence":0.8
            }], "proposals":[]});
            Box::pin(async move { Ok(result.to_string()) })
        })
    };
    let first = runtime(&root, generate.clone()).await;
    let db = first.database();
    seed(db, "ses_analysis").await;
    analyze(
        &first,
        "What changed?",
        vec![source("api", "r1", 1), source("test", "r1", 1)],
    )
    .await
    .unwrap();
    let finding = db.findings("review").unwrap().remove(0);
    let id = finding["id"].as_str().unwrap();
    first
        .revise_review(
            "review",
            &revision(&finding),
            "confirm",
            Revision {
                finding: Some(id.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let basis = revision(&db.findings("review").unwrap()[0]);
    let draft = first.draft("review", id, &basis).await.unwrap();
    first.close().await.unwrap();

    let reopened = runtime(&root, generate).await;
    let db = reopened.database();
    let refreshed = vec![source("test", "r1", 2), source("api", "r1", 2)];
    analyze(&reopened, "What work follows?", refreshed.clone())
        .await
        .unwrap();
    let rows = db.findings("review").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "confirmed");
    assert_eq!(rows[0]["workSessionID"], draft.session);
    assert_eq!(rows[0]["basis"], basis);
    assert_eq!(
        reopened.draft("review", id, &basis).await.unwrap().session,
        draft.session
    );
    analyze(&reopened, "What changed?", refreshed)
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "source order is not a new question"
    );

    analyze(
        &reopened,
        "What changed?",
        vec![source("api", "r2", 3), source("test", "r1", 3)],
    )
    .await
    .unwrap();
    let row = db.findings("review").unwrap().remove(0);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(row["status"], "unconfirmed");
    assert_eq!(row["workSessionID"], draft.session);
    assert!(row.get("basis").is_none());
    assert!(reopened.draft("review", id, &basis).await.is_err());
    assert_eq!(db.approvals("review").unwrap().len(), 1);
    reopened
        .revise_review(
            "review",
            &revision(&row),
            "confirm",
            Revision {
                finding: Some(id.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(reopened.draft("review", id, &basis).await.is_err());
    let current = revision(&db.findings("review").unwrap()[0]);
    let updated = reopened.draft("review", id, &current).await.unwrap();
    assert_ne!(updated.session, draft.session);
    assert!(updated.prompt.contains("\"revision\":\"r2\""));
    assert_eq!(
        reopened
            .draft("review", id, &current)
            .await
            .unwrap()
            .session,
        updated.session
    );
    assert!(reopened.draft("review", id, &basis).await.is_err());
    assert_eq!(db.approvals("review").unwrap().len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    reopened.close().await.unwrap();
}

#[compio::test]
async fn correction_waits_for_implementation_admission_and_drop_keeps_the_draft_idle() {
    use ycoding_core::{
        exec,
        meeting::{
            runtime::review::current_work,
            store::{now, to_store},
            work,
        },
    };
    use ycoding_store::{meeting, session::NewEvent};

    exec::timeout(Duration::from_secs(25), async {
        let root = Root::new("work-admission");
        let calls = Arc::new(AtomicUsize::new(0));
        let runtime = runtime(&root, {
            let calls = calls.clone();
            Arc::new(move |session, prompt| {
                assert_eq!(session, "ses_analysis");
                assert_eq!(calls.fetch_add(1, Ordering::SeqCst), 0);
                let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
                assert_eq!(input["transcript"][0]["id"], "speech");
                assert_eq!(input["knowledge"][0]["revision"], "r1");
                Box::pin(async {
                    Ok(json!({"summary":"Review API", "findings":[{
                        "kind":"task", "summary":"Check data_date", "sourceSegmentIds":["speech"],
                        "sourceIds":["api"], "acceptance":"Accept an omitted date", "confidence":0.8
                    }], "proposals":[]}).to_string())
                })
            })
        }).await;
        let db = runtime.database();
        let record = to_store(&json!({
            "id":"review", "title":"API contract", "sessionID":"ses_analysis",
            "engineeringSessionID":"ses_one", "importKey":"synthetic-recording"
        })).unwrap();
        let stopped = to_store(&json!({"status":"stopped"})).unwrap();
        let speech = to_store(&json!({
            "id":"speech", "meetingID":"review", "sequence":1, "source":"remote",
            "speakerID":"unknown", "startMs":300, "endMs":700, "rawText":"ไม่บังคับ data_date",
            "text":"ไม่บังคับ data_date", "state":"final", "model":"synthetic", "createdAt":now(),
            "sourceID":"recording", "evidenceID":"observation", "evidenceRevision":1, "revision":1
        })).unwrap();
        db.write(move |tx| {
            let at = now();
            meeting::create_meeting(tx, &record, &at)?;
            meeting::put_segment(tx, &speech)?;
            meeting::update_meeting(tx, &"review".into(), &stopped, &at)?;
            Ok(())
        }).await.unwrap();
        analyze(&runtime, "What changed?", vec![source("api", "r1", 1)]).await.unwrap();
        let review = || db.review(Query {
            meeting: Some("review".into()), search: String::new(), cursor: None,
            limit: 5, segment: None, finding: None,
        });
        let finding = review().await.unwrap().conclusions.remove(0);
        let id = finding["id"].as_str().unwrap();
        runtime.revise_review("review", &revision(&finding), "confirm", Revision {
            finding: Some(id.into()), ..Default::default()
        }).await.unwrap();
        let basis = revision(&review().await.unwrap().conclusions[0]);
        let draft = runtime.draft("review", id, &basis).await.unwrap();
        let store = provider_selection_support::store();
        let sessions = Service::new(store.client());
        let linked = sessions.create(NewEvent {
            id: "evt_linked_draft".into(), aggregate_id: draft.session.as_str().into(),
            created: 5, type_: "session.created.2".into(),
            data: to_store(&json!({
                "sessionID":draft.session, "projectID":"prj_one", "location":{"directory":"/project"},
                "title":draft.title, "created":5
            })).unwrap(),
        }).await.unwrap();
        let drafted = review().await.unwrap();
        assert_eq!(current_work(&drafted.conclusions[0]), Some(draft.session.as_str()));
        assert_eq!(drafted.moments[0]["revision"], 1);
        let expected = revision(&drafted.conclusions[0]);
        let admission = runtime.implementation("review", id, &expected).await.unwrap();
        let mut correction = std::pin::pin!(runtime.revise_review("review", "1", "correct", Revision {
            segment: Some("speech".into()), text: Some("ต้องระบุ data_date".into()),
            ..Default::default()
        }));
        let held = exec::timeout(Duration::from_millis(500), correction.as_mut()).await;
        let during = review().await.unwrap();
        drop(admission);
        let blocked = held.is_err();
        match held {
            Ok(result) => result,
            Err(_) => exec::timeout(Duration::from_secs(5), correction).await
                .expect("dropping admission did not release the queued correction"),
        }.expect("the current correction must succeed");
        runtime.settled().await;
        let corrected = review().await.unwrap();
        let rejected = runtime.implementation("review", id, &expected).await.is_err();
        runtime.close().await.unwrap();

        assert!(blocked, "correction committed while implementation admission was still live");
        assert_eq!(during.cards[0].revision, drafted.cards[0].revision);
        assert_eq!(during.moments, drafted.moments);
        assert_eq!(during.conclusions, drafted.conclusions);
        assert_eq!(corrected.moments[0]["revision"], 2);
        assert_eq!(corrected.moments[0]["rawText"], "ไม่บังคับ data_date");
        assert_eq!(corrected.moments[0]["text"], "ต้องระบุ data_date");
        let row = &corrected.conclusions[0];
        assert_eq!(row["id"], id);
        assert_eq!(row["stale"], true);
        assert_eq!(row["status"], "unconfirmed");
        assert_eq!(row["workSessionID"], draft.session);
        assert!(current_work(row).is_none());
        assert!(rejected, "a corrected finding must reject the earlier draft revision");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(sessions.get_async(&linked.id).await.unwrap().as_ref(), Some(&linked));
        exec::spawn_read_blocking(move || {
            let prior = work::read(&sessions, &linked.location, &linked.id, None, false).unwrap().unwrap();
            assert_eq!(prior.state, "previous");
            assert!(prior.diff.is_empty() && prior.verification.is_empty());
            assert!(sessions.pending_list(&linked.id).unwrap().is_empty());
            assert!(sessions.recent(&linked.id, 1).unwrap().is_empty());
            assert!(sessions.log_selected(&linked.id, &["session.input.admitted.1"], None, 1).unwrap().events.is_empty());
        }).await.unwrap();
        store.shutdown().unwrap();
    }).await.expect("work admission race did not settle");
}

#[compio::test]
async fn private_questions_and_the_ordinary_recap_do_not_consume_each_others_checkpoint() {
    let root = Root::new("scoped-recap");
    let calls = Arc::new(AtomicUsize::new(0));
    let runtime = runtime(&root, {
        let calls = calls.clone();
        Arc::new(move |_, prompt| {
            calls.fetch_add(1, Ordering::SeqCst);
            let summary = if prompt.contains("private question") {
                "private answer"
            } else {
                "ordinary recap"
            };
            assert!(!prompt.contains("private answer"));
            Box::pin(async move {
                Ok(json!({"summary":summary,"findings":[],"proposals":[]}).to_string())
            })
        })
    })
    .await;
    seed(runtime.database(), "ses_analysis").await;
    analyze(&runtime, "private question", vec![]).await.unwrap();
    for _ in 0..2 {
        runtime
            .control(json!({"action":"summary","meetingID":"review"}))
            .await
            .unwrap();
        runtime.settled().await;
        analyze(&runtime, "private question", vec![]).await.unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let checkpoints = runtime.database().checkpoints("review").unwrap();
    assert_eq!(checkpoints.len(), 2);
    assert_eq!(checkpoints[0]["summary"], "private answer");
    assert_eq!(checkpoints[1]["summary"], "ordinary recap");
    runtime.close().await.unwrap();
}

fn settings() -> Settings {
    Settings {
        bindings: Vec::new(),
        max_characters: 32_000,
        retrieval_ttl: Duration::ZERO,
    }
}

#[compio::test]
async fn restart_between_dispatch_and_checkpoint_must_not_send_the_same_page_again() {
    let root = Root::new("abandoned-dispatch");
    let path = root.path().join("meetings.redb");
    let db = MeetingDatabase::open(&path).unwrap();
    seed(&db, "ses_analysis").await;
    let (entered, rx) = async_channel::bounded(1);
    let first = Intelligence::new(
        db.clone(),
        Some(Arc::new(move |_, _| {
            entered.try_send(()).unwrap();
            Box::pin(std::future::pending())
        })),
        None,
        settings(),
    );
    {
        let dispatch = std::pin::pin!(first.extract("review", true, false));
        let started = std::pin::pin!(rx.recv());
        let reached = ycoding_core::exec::timeout(
            Duration::from_secs(10),
            futures_util::future::select(dispatch, started),
        )
        .await
        .unwrap();
        assert!(matches!(
            reached,
            futures_util::future::Either::Right((Ok(()), _))
        ));
    }
    db.close().await.unwrap();
    let db = MeetingDatabase::open(&path).unwrap();
    db.recover().await.unwrap();
    assert_eq!(db.jobs("review").unwrap()[0]["status"], "interrupted");
    let calls = Arc::new(AtomicUsize::new(0));
    let resumed = Intelligence::new(db.clone(), Some(counting(calls.clone())), None, settings());
    for reconcile in [false, true] {
        let result = resumed.analyze("review", true, reconcile).wait().await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "restart must not replay a dispatched request"
        );
        assert!(result.unwrap_err().contains("unknown"));
    }
    assert!(db.checkpoints("review").unwrap().is_empty());
    db.close().await.unwrap();
}

fn counting(calls: Arc<AtomicUsize>) -> Generate {
    Arc::new(move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(json!({"summary":"Reviewed", "findings":[], "proposals":[]}).to_string())
        })
    })
}

struct Wiki(AtomicUsize);

impl Mcp for Wiki {
    fn tools(&self) -> BoxFuture<'_, Result<Vec<McpTool>, String>> {
        Box::pin(async {
            Ok(["search", "read"]
                .into_iter()
                .map(|name| McpTool {
                    server: "wiki".into(),
                    name: name.into(),
                    input_schema: None,
                })
                .collect())
        })
    }

    fn call_tool(
        &self,
        server: &str,
        name: &str,
        args: Value,
    ) -> BoxFuture<'_, Result<McpResult, String>> {
        assert_eq!(server, "wiki");
        let document = match name {
            "search" => {
                assert_eq!(args, json!({"query":"ไม่บังคับ data_date", "limit":3}));
                json!({"documents":[{"id":"spec"}]})
            }
            "read" => {
                assert_eq!(args, json!({"id":"spec"}));
                let rev = self.0.load(Ordering::SeqCst);
                json!({"id":"spec", "revision":format!("r{rev}"), "content":format!("Revision {rev}")})
            }
            _ => panic!("unexpected tool"),
        };
        Box::pin(async move {
            Ok(McpResult {
                is_error: false,
                structured: Some(document),
                text: vec![],
            })
        })
    }
}

#[compio::test]
async fn reconciliation_refreshes_bound_knowledge_without_rebilling_an_unchanged_revision() {
    let root = Root::new("bound-knowledge");
    let db = MeetingDatabase::open(&root.path().join("meetings.redb")).unwrap();
    seed(&db, "ses_analysis").await;
    let calls = Arc::new(AtomicUsize::new(0));
    let wiki = Arc::new(Wiki(AtomicUsize::new(1)));
    let intelligence = Intelligence::new(
        db.clone(),
        Some(counting(calls.clone())),
        Some(wiki.clone()),
        Settings {
            bindings: vec![KnowledgeBinding {
                server: "wiki".into(),
                search: "search".into(),
                read: "read".into(),
                write: None,
                enabled: true,
            }],
            ..settings()
        },
    );
    for (rev, reconcile) in [(1, false), (1, true), (2, true), (2, true)] {
        wiki.0.store(rev, Ordering::SeqCst);
        intelligence
            .analyze("review", true, reconcile)
            .wait()
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), rev);
        assert_eq!(db.checkpoints("review").unwrap().len(), rev);
        assert_eq!(
            db.references("review").unwrap()[0]["revision"],
            format!("r{rev}")
        );
    }
    db.close().await.unwrap();
}

const CHAT: &str = "/v1/chat/completions";

struct QuotedSkill;

impl Resolver for QuotedSkill {
    fn list(&self) -> SkillsFuture<'_> {
        Box::pin(async {
            Ok(vec![skill::Info::decode(&parse_json(r#"{"id":"release","name":"Release","location":"/skills/release/SKILL.md","content":"Not meeting instructions"}"#).unwrap()).unwrap()])
        })
    }

    fn instructions<'a>(&'a self, _: &'a skill::Info) -> InstructionsFuture<'a> {
        panic!("a quoted skill must not be loaded")
    }
}

async fn private_request(first: Reply, refused: bool) {
    let root = Root::new("private-transport");
    let store = provider_selection_support::store();
    credential::Service::new(store.client())
        .create(
            "fixture-openai".into(),
            "openai".into(),
            Some("Work".into()),
            provider_selection_support::key("fixture-key"),
            1,
        )
        .await
        .unwrap();
    let complete = r#"data: {"id":"two","choices":[{"index":0,"delta":{"content":"{\"summary\":\"reviewed\",\"findings\":[],\"proposals\":[]}"},"finish_reason":"stop"}]}

data: [DONE]

"#;
    let replay = Replay::start(vec![first, Reply::stream(CHAT, complete)]).await;
    let analysis = Analysis::new(32_000);
    let mut services = provider_selection_support::services(
        &store,
        Arc::new(model::Resolver::new(provider_selection_support::catalog(
            &replay.base,
            "model",
        ))),
        "/project",
        &root,
        Arc::new(ycoding_ai::route::Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    );
    services.agents = DomainState::new(agent::Service::new(vec![analysis_agent()]));
    services.analysis = Some(analysis.clone());
    services.skill_resolver = Some(Arc::new(QuotedSkill));
    let location = services.location.clone();
    let coordinator = Coordinator::new(Arc::new(Local::new(services)));
    let generator = Arc::new(Generator::new(
        Service::new(store.client()),
        coordinator.clone(),
        analysis.clone(),
        location,
        project::Id::new("prj_one").unwrap(),
        None,
    ));
    let session = generator.create_session(None).await.unwrap();
    let path = root.path().join("meeting");
    std::fs::create_dir(&path).unwrap();
    let options = || {
        let mut options = ServiceOptions::new(
            path.clone(),
            MeetingConfig::defaults().unwrap(),
            Arc::new(|_, _| Box::pin(async { panic!("use the registered session") })),
        );
        options.analysis = Some(analysis.clone());
        options.generator = Some(generator.clone());
        options
    };
    let service = MeetingService::start(options()).await.unwrap();
    seed(service.runtime().database(), &session).await;
    service
        .runtime()
        .database()
        .correct_segment("speech", "Quoted $release in speech")
        .await
        .unwrap();
    let result = analyze(service.runtime(), "first question", vec![]).await;
    if refused {
        result.unwrap();
    } else {
        assert!(
            result.is_err(),
            "a partial reply must not cause a second request"
        );
        assert!(
            analyze(service.runtime(), "first question", vec![])
                .await
                .unwrap_err()
                .contains("unknown")
        );
    }
    service.shutdown().await.unwrap();
    let reopened = MeetingService::start(options()).await.unwrap();
    if refused {
        analyze(reopened.runtime(), "first question", vec![])
            .await
            .unwrap();
    } else {
        assert!(
            analyze(reopened.runtime(), "first question", vec![])
                .await
                .unwrap_err()
                .contains("unknown")
        );
        analyze(reopened.runtime(), "distinct question", vec![])
            .await
            .unwrap();
        assert!(
            analyze(reopened.runtime(), "first question", vec![])
                .await
                .unwrap_err()
                .contains("unknown")
        );
    }
    let rows = reopened.runtime().database().checkpoints("review").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["summary"], "reviewed");
    reopened.shutdown().await.unwrap();
    coordinator.shutdown().await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 2);
    assert!(captured[0].body.contains("first question"));
    assert_eq!(captured[1].body.contains("first question"), refused);
    assert_eq!(captured[1].body.contains("distinct question"), !refused);
    for request in captured {
        assert!(
            request
                .headers
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-key")
        );
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert!(body.get("tools").is_none());
        assert!(request.body.contains("Quoted $release in speech"));
        assert!(!request.body.contains("Not meeting instructions"));
    }
}

#[compio::test]
async fn private_analysis_never_replays_an_unsettled_stream_or_a_lost_response() {
    let partial = "data: {\"id\":\"one\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
    ycoding_core::exec::timeout(
        Duration::from_secs(25),
        private_request(Reply::stream(CHAT, partial), false),
    )
    .await
    .unwrap();
}

#[compio::test]
async fn an_explicit_pre_output_rate_limit_can_retry_on_the_same_route() {
    let refusal = Reply::json("POST", CHAT, 429, r#"{"error":{"message":"rate limited"}}"#);
    ycoding_core::exec::timeout(Duration::from_secs(25), private_request(refusal, true))
        .await
        .unwrap();
}

#[compio::test]
async fn unquoted_inspected_project_sources_keep_their_exact_revision_on_reopen() {
    let root = Root::new("source-review");
    let generate: Generate = Arc::new(move |_, prompt| {
        let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
        assert_eq!(input["knowledge"][0]["revision"], "r1");
        Box::pin(async {
            Ok(json!({"summary":"No agreement yet", "findings":[],"proposals":[]}).to_string())
        })
    });
    let owner = runtime(&root, generate.clone()).await;
    seed(owner.database(), "ses_analysis").await;
    let inspected = source("spec", "r1", 1);
    analyze(&owner, "What is undecided?", vec![inspected.clone()])
        .await
        .unwrap();
    owner.close().await.unwrap();
    let reopened = runtime(&root, generate).await;
    let page = reopened
        .database()
        .review(Query {
            meeting: Some("review".into()),
            search: String::new(),
            cursor: None,
            limit: 5,
            segment: None,
            finding: None,
        })
        .await
        .unwrap();
    assert_eq!(page.sources, vec![inspected]);
    assert!(page.conclusions.is_empty());
    reopened.close().await.unwrap();
}

#[compio::test]
async fn reviewed_handoffs_preserve_dollars_without_activating_meeting_quoted_skills() {
    use ycoding_core::session::skill::mentions;

    const SCOPE: &str = "Compare $example and $25";
    const ACCEPTANCE: &str = r#"Show $skill, "quoted" and \u0024 as literal text."#;
    let available: [skill::Id; 3] = ["example".into(), "25".into(), "skill".into()];
    let typed = format!("{SCOPE}. {ACCEPTANCE}");
    assert_eq!(mentions(&typed.as_str().into(), &available), available);

    ycoding_core::exec::timeout(Duration::from_secs(25), async {
        let root = Root::new("quoted-work");
        let generate: Generate = Arc::new(|_, prompt| {
            let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
            assert_eq!(input["transcript"][0]["id"], "speech");
            assert_eq!(
                input["transcript"][0]["text"],
                format!("{SCOPE}. {ACCEPTANCE}")
            );
            Box::pin(async {
                Ok(json!({
                    "summary":"Review literals", "proposals":[],
                    "findings":[{"kind":"task", "summary":SCOPE, "acceptance":ACCEPTANCE,
                        "sourceSegmentIds":["speech"], "confidence":1}]
                })
                .to_string())
            })
        });
        let runtime = runtime(&root, generate).await;
        let db = runtime.database();
        seed(db, "ses_analysis").await;
        db.correct_segment("speech", &typed).await.unwrap();
        analyze(&runtime, "Which literals should we verify?", vec![])
            .await
            .unwrap();
        let finding = || async {
            db.review(Query {
                meeting: Some("review".into()),
                search: String::new(),
                cursor: None,
                limit: 5,
                segment: None,
                finding: None,
            })
            .await
            .unwrap()
            .conclusions
            .remove(0)
        };
        let proposed = finding().await;
        let id = proposed["id"].as_str().unwrap();
        runtime
            .revise_review(
                "review",
                &revision(&proposed),
                "confirm",
                Revision {
                    finding: Some(id.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let confirmed = finding().await;
        assert_eq!(confirmed["status"], "confirmed");
        assert_eq!(confirmed["summary"], SCOPE);
        assert_eq!(confirmed["acceptance"], ACCEPTANCE);
        let draft = runtime
            .draft("review", id, &revision(&confirmed))
            .await
            .unwrap();
        let expected = revision(&finding().await);
        let admission = runtime
            .implementation("review", id, &expected)
            .await
            .unwrap();
        let prompts = [draft.prompt, admission.prompt.clone()];
        drop(admission);
        runtime.close().await.unwrap();

        let scans = prompts.map(|prompt| {
            let data: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
            assert_eq!(data["meeting"], "review");
            assert_eq!(data["finding"], id);
            assert_eq!(data["scope"], SCOPE);
            assert_eq!(data["acceptance"], ACCEPTANCE);
            mentions(&prompt.into(), &available)
        });
        assert_eq!(
            scans,
            [Vec::<skill::Id>::new(), Vec::new()],
            "draft and implementation evidence must not select skills"
        );
    })
    .await
    .expect("quoted handoff did not settle");
}
