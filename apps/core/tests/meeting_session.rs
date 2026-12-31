use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use ycoding_core::{
    meeting::{
        ask::Questions,
        config::{AnalysisModel, MeetingConfig},
        intelligence::{self, Intelligence, Mcp, ServiceMcp, Settings},
        runtime::{MeetingRuntime, RuntimeOptions, SessionFactory, review},
        service::{MeetingService, ServiceOptions},
        store::{MeetingDatabase, now, to_store},
    },
    resources::{
        attachment_store,
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{
        analysis::{Analysis, Generator, SYSTEM, analysis_agent},
        run_coordinator::Coordinator,
        runner::{Local, Services, WallClock},
        store::Service as SessionStore,
    },
    tools::registry::Registry,
};
use ycoding_schema::{DomainDecode, parse_json, project, session, session_message};
use ycoding_store::meeting as records;

#[path = "session_support/guardrails.rs"]
mod guardrails;
#[path = "session_support/mod.rs"]
mod support;

static NEXT: AtomicU64 = AtomicU64::new(0);

async fn bounded<T>(work: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(25), work)
        .await
        .expect("session seam test exceeded 25 seconds")
}

fn scratch(prefix: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "ycoding-meeting-session-{}-{}-{}",
        prefix,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn sse(content: &str) -> String {
    let first = json!({"id":"reply","choices":[{"index":0,"delta":{"content":content},"finish_reason":null}]})
        .to_string();
    let last = json!({"id":"reply","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2}}).to_string();
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}

async fn loopback(
    replies: Vec<String>,
) -> (
    String,
    async_channel::Receiver<ycoding_schema::JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(async move {
        for reply in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let boundary = loop {
                let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
                let read = res.unwrap();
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
                let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
                let read = res.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let body =
                parse_json(std::str::from_utf8(&request[boundary..boundary + length]).unwrap())
                    .unwrap();
            send.try_send(body).unwrap();
            let response = format!(
                "HTTP/1.1 200 Response\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            stream.write_all(response).await.0.unwrap();
        }
    });
    (address, receive, task)
}

fn registry() -> Arc<Registry> {
    Arc::new(Registry::new(
        Arc::new(ycoding_core::resources::tool_output_store::Store::new(
            &ycoding_core::resources::config::Roots::development(
                &std::env::temp_dir().join("ycoding-meeting-session-output"),
            )
            .unwrap(),
        )),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    ))
}

fn local(
    store: &ycoding_store::Store,
    endpoint: &str,
    registry: Arc<Registry>,
    analysis: Arc<Analysis>,
) -> Local {
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "fixtures/model-catalog/models-dev-reasoning.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    Local::new(Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        store: SessionStore::new(store.client()),
        events: ycoding_core::event_feed::Feed::attach(&store.client()),
        location: ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap(),
        models: Arc::new(model::Resolver::new(catalog)),
        agents: ycoding_core::resources::domain_state::DomainState::new(
            ycoding_core::resources::agent::Service::new(vec![analysis_agent()]),
        ),
        credentials: credential::Service::new(store.client()),
        tools: registry,
        attachments: Arc::new(
            attachment_store::Store::new(std::env::temp_dir().join("ycoding-session-attachments"))
                .unwrap(),
        ),
        instructions: Vec::new(),
        analysis: Some(analysis),
        clock,
        executor: Arc::new(ycoding_ai::route::Executor::new(
            ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: Default::default(),
        guardrails: guardrails::guardrails(store),
        helpers: Default::default(),
        skill_resolver: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        claude: None,
        auth: None,
    })
}

struct Seam {
    analysis: Arc<Analysis>,
    generator: Arc<Generator>,
    coordinator: Coordinator,
    task: ycoding_core::exec::TaskHandle<()>,
}

async fn seam(
    store: &ycoding_store::Store,
    replies: Vec<String>,
) -> (Seam, async_channel::Receiver<ycoding_schema::JsonValue>) {
    let analysis = Analysis::new(32_000);
    let (endpoint, requests, task) = loopback(replies).await;
    let coordinator = Coordinator::new(Arc::new(local(
        store,
        &endpoint,
        registry(),
        analysis.clone(),
    )));
    let location =
        ycoding_schema::location::Ref::decode(&parse_json(r#"{"directory":"/project"}"#).unwrap())
            .unwrap();
    let generator = Arc::new(Generator::new(
        SessionStore::new(store.client()),
        coordinator.clone(),
        analysis.clone(),
        location,
        project::Id::new("prj_one").unwrap(),
        None,
    ));
    (
        Seam {
            analysis,
            generator,
            coordinator,
            task,
        },
        requests,
    )
}

fn segment(id: &str, sequence: i64, text: &str) -> Value {
    json!({
        "id": id, "meetingID": "meeting", "sequence": sequence, "source": "remote",
        "speakerID": "remote-unknown", "startMs": sequence * 1000, "endMs": sequence * 1000 + 900,
        "rawText": text, "text": text, "state": "final", "model": "test-model",
        "createdAt": "2026-10-12T00:00:00.000Z",
    })
}

fn body(value: &ycoding_schema::JsonValue) -> Value {
    serde_json::from_str(&ycoding_schema::stringify_json(value)).unwrap()
}

fn extraction(summary: &str) -> String {
    json!({"summary": summary, "findings": [], "proposals": []}).to_string()
}

async fn erasure_store() -> ycoding_store::Store {
    let store = ycoding_store::Store::disposable(
        ycoding_store::Options::core(),
        ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        ycoding_store::Metadata::new([7; 16], 1),
    )
    .unwrap();
    store.submit(support::seed).unwrap().await.unwrap();
    store
}

impl Seam {
    async fn start(&self, root: &std::path::Path, retention_days: Option<u32>) -> MeetingService {
        let generator = self.generator.clone();
        let mut config = MeetingConfig::defaults().unwrap();
        config.storage.retention_days = retention_days;
        let mut options = ServiceOptions::new(
            root.to_owned(),
            config,
            Arc::new(move |parent, _| {
                let generator = generator.clone();
                Box::pin(async move { generator.create_session(parent.as_deref()).await })
            }),
        );
        options.generator = Some(self.generator.clone());
        options.analysis = Some(self.analysis.clone());
        MeetingService::start(options).await.unwrap()
    }

    async fn finish(mut self, requests: async_channel::Receiver<ycoding_schema::JsonValue>) {
        self.coordinator.shutdown().await.unwrap();
        assert!(requests.is_empty(), "unexpected generation at shutdown");
        assert!(!self.task.is_finished(), "extra loopback reply consumed");
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
    }
}

async fn seed_import(runtime: &MeetingRuntime, id: &str, text: &str) -> session::Id {
    let private = runtime
        .create_session(None, runtime.config().analysis.model)
        .await
        .unwrap();
    let meeting = to_store(&json!({
        "id":id, "title":"Review", "sessionID":private, "engineeringSessionID":"ses_one",
        "importKey":format!("recording-{id}"), "package":format!("package-{id}")
    }))
    .unwrap();
    let mut speech = segment(&format!("{id}-speech"), 1, text);
    speech["meetingID"] = json!(id);
    let speech = to_store(&speech).unwrap();
    let stopped = to_store(&json!({"status":"stopped"})).unwrap();
    let key = ycoding_schema::LosslessString::from(id);
    runtime
        .database()
        .write(move |tx| {
            let stamp = now();
            records::create_meeting(tx, &meeting, &stamp)?;
            records::update_meeting(tx, &key, &stopped, &stamp)?;
            records::put_segment(tx, &speech)
        })
        .await
        .unwrap();
    let selected = runtime
        .control(json!({"action":"select","meetingID":id}))
        .await
        .unwrap();
    assert_eq!(selected["meeting"]["sessionID"], private);
    assert_eq!(selected["segments"][0]["text"], text);
    session::Id::new(private).unwrap()
}

async fn review_meeting(runtime: &MeetingRuntime) -> review::Page {
    runtime
        .database()
        .review(review::Query {
            meeting: Some("meeting".into()),
            search: String::new(),
            cursor: None,
            limit: 10,
            segment: None,
            finding: None,
        })
        .await
        .unwrap()
}

async fn ask_page(service: &MeetingService, question: &str, expected: &str) {
    let view = service.view_url();
    let (_, key) = view.split_once("#key=").unwrap();
    let response = ycoding_core::exec::http_client()
        .unwrap()
        .post(format!("{}/view/ask", service.url()))
        .unwrap()
        .header("origin", service.url())
        .unwrap()
        .header("authorization", format!("Bearer {key}"))
        .unwrap()
        .header("content-type", "application/json")
        .unwrap()
        .body(json!({"question":question}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let entry: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(entry["status"], "answered");
    assert_eq!(entry["answer"], expected);
}

async fn completed_private_sessions(
    service: &MeetingService,
    sessions: &SessionStore,
    requests: &async_channel::Receiver<ycoding_schema::JsonValue>,
) -> [session::Id; 2] {
    let runtime = service.runtime();
    let analysis = seed_import(runtime, "meeting", "Retired evidence").await;
    let page = review_meeting(runtime).await;
    runtime
        .analyze_project("meeting", &page.cards[0].revision, None, None, Vec::new())
        .await
        .unwrap();
    let page = review_meeting(runtime).await;
    assert_eq!(page.summary.as_deref(), Some("Retired summary"));
    assert_eq!(page.state.as_deref(), Some("done"));
    let before = sessions.index_snapshot().unwrap();
    ask_page(service, "Retired question?", "Retired answer").await;
    for marker in ["Retired evidence", "Retired question?"] {
        let request = body(&requests.try_recv().unwrap());
        assert!(
            request["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains(marker)
        );
        assert!(request.get("tools").is_none());
    }
    assert!(requests.is_empty());
    let created = sessions
        .list(&Default::default())
        .unwrap()
        .into_iter()
        .filter(|row| before.get(row.id.as_lossless()).is_none())
        .collect::<Vec<_>>();
    assert_eq!(
        created.len(),
        1,
        "a completed Ask has its own private Session"
    );
    [analysis, created[0].id.clone()]
}

async fn assert_private_history(sessions: &SessionStore, ids: &[session::Id; 2]) {
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    for (id, prompt, reply) in [
        (&ids[0], "Retired evidence", "Retired summary"),
        (&ids[1], "Retired question?", "Retired answer"),
    ] {
        let page = sessions
            .snapshot_staged_async(id, 20, None, &activity)
            .await
            .unwrap();
        assert!(page.messages.iter().any(|item| {
            matches!(item.as_ref(), session_message::Info::User(user)
                if user.text.as_str().unwrap().contains(prompt))
        }));
        assert!(page.messages.iter().any(|item| {
            let session_message::Info::Assistant(answer) = item.as_ref() else {
                return false;
            };
            answer.content.iter().any(|part| {
                matches!(part, session_message::AssistantContent::Text(text)
                    if text.text.as_str().unwrap().contains(reply))
            })
        }));
    }
}

async fn assert_erased(sessions: &SessionStore, seam: &Seam, ids: &[session::Id; 2]) {
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let [analysis, ask] = ids;
    assert_eq!(
        (
            sessions.get_async(analysis).await.unwrap().is_some(),
            sessions.get_async(ask).await.unwrap().is_some()
        ),
        (false, false),
        "private analysis and completed Ask must both leave the Session store"
    );
    for id in ids {
        assert!(
            !seam.analysis.contains(id),
            "erased private Session still registered"
        );
        assert!(!seam.coordinator.is_active(id));
        assert!(matches!(
            sessions
                .snapshot_staged_async(id, 20, None, &activity)
                .await,
            Err(ycoding_store::Error::Domain {
                kind: "not_found",
                ..
            })
        ));
    }
}

#[compio::test]
async fn meeting_erasure_deletes_only_owned_sessions_and_fences_old_revisions_on_reimport() {
    bounded(async {
        let root = scratch("erasure");
        let store = erasure_store().await;
        let sessions = SessionStore::new(store.client());
        let roots = sessions.list(&Default::default()).unwrap();
        assert_eq!(roots.len(), 2);
        let (seam, requests) = seam(
            &store,
            vec![
                sse(&extraction("Retired summary")),
                sse("Retired answer"),
                sse("Fresh answer"),
                sse("Unexpected generation"),
            ],
        )
        .await;
        let service = seam.start(&root, None).await;
        let runtime = service.runtime();
        let ids = completed_private_sessions(&service, &sessions, &requests).await;
        assert!(ids.iter().all(|id| seam.analysis.contains(id)));
        let prior = review_meeting(runtime).await;
        runtime
            .database()
            .rename_meeting("meeting", "Updated title")
            .await
            .unwrap();
        let current = review_meeting(runtime).await;
        let revision = &current.cards[0].revision;
        assert_ne!(revision, &prior.cards[0].revision);
        let stale = runtime
            .revise_review(
                "meeting",
                &prior.cards[0].revision,
                "delete",
                review::Revision {
                    confirmed: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(stale.contains("Meeting changed"));
        let unchanged = review_meeting(runtime).await;
        assert_eq!(unchanged.cards[0].revision, *revision);
        assert_eq!(unchanged.summary, current.summary);
        assert_eq!(unchanged.moments, current.moments);
        assert_private_history(&sessions, &ids).await;
        assert!(requests.is_empty());
        runtime
            .revise_review(
                "meeting",
                revision,
                "delete",
                review::Revision {
                    confirmed: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(runtime.database().get_meeting("meeting").unwrap().is_none());
        assert!(requests.is_empty(), "delete must not generate");
        assert_erased(&sessions, &seam, &ids).await;
        assert_eq!(sessions.list(&Default::default()).unwrap(), roots);

        let fresh = seed_import(runtime, "meeting", "Replacement evidence").await;
        assert!(!ids.contains(&fresh));
        let replacement = review_meeting(runtime).await;
        assert!(replacement.summary.is_none() && replacement.state.is_none());
        assert_eq!(replacement.moments.len(), 1);
        assert_eq!(replacement.moments[0]["text"], "Replacement evidence");
        let stale = runtime
            .revise_review(
                "meeting",
                revision,
                "delete",
                review::Revision {
                    confirmed: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(stale.contains("Meeting changed"));
        assert!(sessions.get_async(&fresh).await.unwrap().is_some());
        assert!(requests.is_empty());
        ask_page(&service, "Fresh question?", "Fresh answer").await;
        let last = body(&requests.try_recv().unwrap()).to_string();
        assert!(last.contains("Replacement evidence") && last.contains("Fresh question?"));
        assert!(!last.contains("Retired"));
        assert_erased(&sessions, &seam, &ids).await;
        service.shutdown().await.unwrap();
        seam.finish(requests).await;
        store.shutdown().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn meeting_erasure_startup_retention_removes_private_history_but_keeps_recent_meetings() {
    bounded(async {
        let root = scratch("erasure-retention");
        let store = erasure_store().await;
        let sessions = SessionStore::new(store.client());
        let (original, requests) = seam(
            &store,
            vec![
                sse(&extraction("Retired summary")),
                sse("Retired answer"),
                sse("Unexpected generation"),
            ],
        )
        .await;
        let service = original.start(&root, None).await;
        let ids = completed_private_sessions(&service, &sessions, &requests).await;
        assert_private_history(&sessions, &ids).await;
        let recent = seed_import(service.runtime(), "recent", "Keep this evidence").await;
        let stopped = to_store(&json!({"status":"stopped"})).unwrap();
        service
            .runtime()
            .database()
            .write(move |tx| {
                records::update_meeting(tx, &"meeting".into(), &stopped, "2020-01-01T00:00:00.000Z")
            })
            .await
            .unwrap();
        service.shutdown().await.unwrap();
        original.finish(requests).await;
        assert_private_history(&sessions, &ids).await;

        let (restarted, requests) = seam(
            &store,
            vec![sse("Kept answer"), sse("Unexpected generation")],
        )
        .await;
        let service = restarted.start(&root, Some(1)).await;
        let db = service.runtime().database();
        assert!(db.get_meeting("meeting").unwrap().is_none());
        assert_eq!(
            db.retained("recent").await.unwrap()["sessionID"],
            recent.as_lossless().as_str().unwrap()
        );
        assert!(requests.is_empty(), "retention must not generate");
        assert_erased(&sessions, &restarted, &ids).await;
        assert!(restarted.analysis.contains(&recent));
        for id in ["ses_one", "ses_two"] {
            assert!(
                sessions
                    .get_async(&session::Id::new(id).unwrap())
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        ask_page(&service, "What remains?", "Kept answer").await;
        let kept = body(&requests.recv().await.unwrap()).to_string();
        assert!(kept.contains("Keep this evidence") && !kept.contains("Retired"));
        service.shutdown().await.unwrap();
        restarted.finish(requests).await;
        store.shutdown().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn session_backed_summary_sends_the_analysis_prompt_as_one_tool_free_request() {
    bounded(async {
        let root = scratch("summary");
        let store = support::store();
        let (seam, requests) =
            seam(&store, vec![sse(&extraction("Discussed authentication"))]).await;
        let session = seam.generator.create_session(None).await.unwrap();
        let created_events = store
            .snapshot()
            .unwrap()
            .scan::<ycoding_core::ycoding_store::session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                256,
            )
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.type_.as_str() == Some("session.created.2")
                    && event.aggregate_id.as_str() == Some(session.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(created_events.len(), 1);
        let created_json = ycoding_schema::stringify_json(&created_events[0].data);
        assert!(
            created_json.contains(r#""scope":"bound""#),
            "{created_json}"
        );
        let database = MeetingDatabase::open(&root.join("meetings.redb")).unwrap();
        database
            .create_meeting("meeting", "Meeting", &session)
            .await
            .unwrap();
        database
            .put_segment(&segment("seg-1", 1, "We should refactor authentication"))
            .await
            .unwrap();
        let intelligence = Intelligence::new(
            database.clone(),
            Some(intelligence::from_generator(seam.generator.clone())),
            None,
            Settings {
                bindings: Vec::new(),
                max_characters: 32_000,
                retrieval_ttl: Duration::from_secs(300),
            },
        );
        intelligence
            .analyze("meeting", true, false)
            .wait()
            .await
            .unwrap();
        let request = body(&requests.recv().await.unwrap());
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], SYSTEM);
        assert_eq!(messages[1]["role"], "user");
        assert!(
            messages[1]["content"]
                .as_str()
                .unwrap()
                .contains("We should refactor authentication")
        );
        assert!(request.get("tools").is_none());
        let checkpoint = database.checkpoints("meeting").unwrap().pop().unwrap();
        assert_eq!(checkpoint["summary"], "Discussed authentication");
        assert_eq!(checkpoint["final"], true);
        database.close().await.unwrap();
        seam.task.await.unwrap();
        seam.coordinator.shutdown().await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn session_backed_ask_answers_from_transcript_in_a_registered_session() {
    bounded(async {
        let root = scratch("ask");
        let store = support::store();
        let (seam, requests) = seam(&store, vec![sse("Friday, citing seg-1")]).await;
        let database = MeetingDatabase::open(&root.join("meetings.redb")).unwrap();
        let factory: SessionFactory = {
            let generator = seam.generator.clone();
            Arc::new(move |parent: Option<String>, _: AnalysisModel| {
                let generator = generator.clone();
                Box::pin(async move { generator.create_session(parent.as_deref()).await })
                    as ycoding_core::meeting::BoxFuture<'static, Result<String, String>>
            })
        };
        let runtime = MeetingRuntime::new(RuntimeOptions {
            directory: root.clone(),
            database: database.clone(),
            config: MeetingConfig::parse(&json!({})).unwrap(),
            create_session: factory,
            provider_factory: None,
            heartbeat_timeout: Duration::from_secs(15),
            generate: Some(intelligence::from_generator(seam.generator.clone())),
            mcp: None,
        })
        .await
        .unwrap();
        let meeting = seam.generator.create_session(None).await.unwrap();
        database
            .create_meeting("meeting", "Meeting", &meeting)
            .await
            .unwrap();
        runtime
            .control(json!({"action": "select", "meetingID": "meeting"}))
            .await
            .unwrap();
        database
            .put_segment(&segment("seg-1", 1, "Ship on Friday"))
            .await
            .unwrap();
        let questions = Questions::with_generator(runtime, seam.generator.clone());
        let entry = questions.ask("What was decided?".into()).await;
        assert_eq!(entry["status"], "answered");
        assert_eq!(entry["answer"], "Friday, citing seg-1");
        let request = body(&requests.recv().await.unwrap());
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], SYSTEM);
        assert!(
            messages[1]["content"]
                .as_str()
                .unwrap()
                .contains("What was decided?")
        );
        assert!(request.get("tools").is_none());
        database.close().await.unwrap();
        seam.task.await.unwrap();
        seam.coordinator.shutdown().await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn service_start_registers_persisted_analysis_sessions() {
    bounded(async {
        let root = scratch("register");
        let database = MeetingDatabase::open(&root.join("meetings.redb")).unwrap();
        database
            .create_meeting("meeting", "Meeting", "ses_persisted1")
            .await
            .unwrap();
        database.close().await.unwrap();
        let analysis = Analysis::new(32_000);
        let mut options = ServiceOptions::new(
            root.clone(),
            MeetingConfig::parse(&json!({})).unwrap(),
            Arc::new(|_, _| Box::pin(async { Ok("ses_runtime".to_owned()) })),
        );
        options.analysis = Some(analysis.clone());
        let service = MeetingService::start(options).await.unwrap();
        assert!(analysis.contains(&session::Id::new("ses_persisted1").unwrap()));
        service.shutdown().await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn service_mcp_constructor_adapts_the_live_core_service() {
    bounded(async {
        let root = scratch("mcp");
        let service = ycoding_core::resources::mcp::Service::new(
            &[],
            root.clone(),
            "1".into(),
            BTreeMap::new(),
            ycoding_core::resources::mcp::client::Hooks::default(),
        )
        .unwrap();
        let mcp = Arc::new(ServiceMcp::new(service));
        assert!(mcp.tools().await.unwrap().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}

#[compio::test]
async fn analysis_prompts_commit_a_staged_revert_before_running() {
    bounded(async {
        let store = support::store();
        let (seam, requests) = seam(&store, vec![sse("first answer"), sse("second answer")]).await;
        let sessions = SessionStore::new(store.client());
        let session = seam.generator.create_session(None).await.unwrap();
        let created_events = store
            .snapshot()
            .unwrap()
            .scan::<ycoding_core::ycoding_store::session::EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                256,
            )
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.type_.as_str() == Some("session.created.2")
                    && event.aggregate_id.as_str() == Some(session.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(created_events.len(), 1);
        let created_json = ycoding_schema::stringify_json(&created_events[0].data);
        assert!(
            created_json.contains(r#""scope":"bound""#),
            "{created_json}"
        );
        assert_eq!(
            seam.generator
                .generate(&session, "first question")
                .await
                .unwrap(),
            "first answer"
        );
        let id = session::Id::new(session.as_str()).unwrap();
        let first_user = sessions
            .context(&id)
            .unwrap()
            .into_iter()
            .find_map(|message| match message {
                ycoding_schema::session_message::Info::User(user) => Some(user.id),
                _ => None,
            })
            .unwrap();
        sessions
            .publish(ycoding_store::session::NewEvent {
                id: "evt_stage_analysis".into(),
                aggregate_id: id.as_lossless().clone(),
                created: chrono::Utc::now().timestamp_millis(),
                type_: "session.revert.staged.1".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{session}","revert":{{"messageID":"{}","files":[]}}}}"#,
                    first_user.as_lossless().to_utf8().unwrap()
                ))
                .unwrap(),
            })
            .await
            .unwrap();
        assert!(sessions.get(&id).unwrap().unwrap().revert.is_some());

        assert_eq!(
            seam.generator
                .generate(&session, "second question")
                .await
                .unwrap(),
            "second answer"
        );

        assert!(sessions.get(&id).unwrap().unwrap().revert.is_none());
        requests.recv().await.unwrap();
        let second = body(&requests.recv().await.unwrap());
        let messages = second["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(
            messages[1]["content"]
                .as_str()
                .unwrap()
                .contains("second question")
        );
        seam.task.await.unwrap();
        seam.coordinator.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_registered_analysis_id_cannot_move_prompts_between_projects_or_workspaces() {
    bounded(async {
        let store = support::store();
        let (seam, requests) = seam(&store, vec![sse("authorized answer")]).await;
        let id = seam.generator.create_session(None).await.unwrap();
        let analysis = Analysis::new(32_000);
        analysis.register(session::Id::new(id.as_str()).unwrap());
        for (location, project) in [
            (
                r#"{"directory":"/project","workspaceID":"wrk_other"}"#,
                "prj_one",
            ),
            (r#"{"directory":"/project"}"#, "prj_other"),
            (r#"{"directory":"/elsewhere"}"#, "prj_one"),
        ] {
            let generator = Generator::new(
                SessionStore::new(store.client()),
                seam.coordinator.clone(),
                analysis.clone(),
                ycoding_schema::location::Ref::decode(&parse_json(location).unwrap()).unwrap(),
                project::Id::new(project).unwrap(),
                None,
            );
            assert!(
                generator.generate(&id, "unrelated project").await.is_err(),
                "a stale meeting row must not authorize this generator"
            );
            assert!(
                requests.is_empty(),
                "a mismatched project must be refused before dispatch"
            );
        }
        assert_eq!(
            seam.generator
                .generate(&id, "private question")
                .await
                .unwrap(),
            "authorized answer"
        );
        assert_eq!(requests.len(), 1);
        seam.task.await.unwrap();
        seam.coordinator.shutdown().await.unwrap();
    })
    .await;
}
