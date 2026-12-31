use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use ycoding_ai::route::Executor;
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        config::Roots,
        credential,
        decision::workflows::{
            CHILD_MODEL, ModelCandidate, RecallAssessmentInput, RecallCandidate,
            assess_recall_candidates, watch_child_model,
        },
        decision::{
            self,
            engine::{DecisionEngine, ExecutionPath},
            feedback::{Contest, Feedback, Policy},
        },
        domain_state::DomainState,
        memory::{Limits, Options as MemoryOptions, Repository, Scope, Service as MemoryService},
        model,
        recall::event::{
            Assignment, Delivery, Event, Lesson, LessonFuture, LessonScope, Lessons,
            NormalizedError, Transport,
        },
        tool_output_store::Store as ToolOutputs,
    },
    session::{
        autonomy::{DecisionMode, State as AutonomyState},
        recall::{Context as RecallContext, Window},
        store::Service as SessionStore,
    },
    tools::{
        code_mode::Cancellation,
        context::Context as ToolContext,
        policy::{
            Authority,
            helper::{Models, Settings as HelperSettings},
            permissions::Permissions,
        },
        registry::{DynamicTool, Options, Registry, Tool},
    },
};
use ycoding_schema::{
    DomainDecode, llm::ToolContent, parse_json, permission, project_id::ProjectId,
    recall::Rejection, session_id::SessionId, session_message,
};
use ycoding_store::{
    Store,
    project::{Project, ProjectTable},
    session::{Document, Session, SessionTable},
};

pub mod filesystem_fixture;
#[path = "session_flow_support/mod.rs"]
pub mod flow;
#[path = "session_support/mod.rs"]
mod support;
pub mod tool_fixture;

enum Reply {
    Stream(String),
    Http(u16, &'static str),
}

fn doc(answers: Value) -> Reply {
    Reply::Stream(json!({"decisions":{"version":1,"answers":answers}}).to_string())
}

fn frames(text: &str) -> String {
    let frames = vec![
        json!({"type":"message_start","message":{"usage":{"input_tokens":20,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":12}}),
        json!({"type":"message_stop"}),
    ];
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let boundary = loop {
        let BufResult(res, buffer) = socket.read(Vec::with_capacity(8192)).await;
        let count = res.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(boundary) = bytes.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break boundary + 4;
        }
    };
    let length = std::str::from_utf8(&bytes[..boundary])
        .unwrap()
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    while bytes.len() < boundary + length {
        let BufResult(res, buffer) = socket.read(Vec::with_capacity(8192)).await;
        let count = res.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
    }
    serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap()
}

struct Provider {
    seen: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Reply>>,
    during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

async fn serve(mut socket: TcpStream, provider: Arc<Provider>, shutdown: Cancellation) {
    let body = futures_util::select_biased! {
        _ = shutdown.cancelled().fuse() => return,
        body = read_request(&mut socket).fuse() => body,
    };
    provider.seen.lock().unwrap().push(body);
    if let Some(during) = provider.during.lock().unwrap().take() {
        during();
    }
    let reply = provider
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("unexpected provider request");
    let (status, kind, body) = match reply {
        Reply::Stream(text) => (200, "text/event-stream", frames(&text)),
        Reply::Http(status, body) => (status, "application/json", body.to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response).await;
}

struct World {
    store: Store,
    provider: Arc<Provider>,
    engine: DecisionEngine,
    feedback: Arc<Feedback>,
    shutdown: Cancellation,
    server: Option<TaskHandle<()>>,
}

impl Drop for World {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(mut server) = self.server.take() {
            server.abort();
        }
    }
}

impl World {
    async fn new(replies: Vec<Reply>) -> Self {
        Self::drawn(replies, |_| true).await
    }

    async fn drawn(
        replies: Vec<Reply>,
        draw: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self::in_store(replies, draw, support::store()).await
    }

    async fn in_store(
        replies: Vec<Reply>,
        draw: impl Fn(&str) -> bool + Send + Sync + 'static,
        store: Store,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(Provider {
            seen: Mutex::new(Vec::new()),
            replies: Mutex::new(replies.into()),
            during: Mutex::default(),
        });
        let shutdown = Cancellation::default();
        let server = {
            let provider = provider.clone();
            let shutdown = shutdown.clone();
            ycoding_core::exec::spawn_local(async move {
                let mut peers = JoinSet::new();
                loop {
                    let accepted = futures_util::select_biased! {
                        _ = shutdown.cancelled().fuse() => break,
                        accepted = listener.accept().fuse() => accepted,
                    };
                    let (socket, _) = accepted.unwrap();
                    peers.spawn_local(serve(socket, provider.clone(), shutdown.clone()));
                }
            })
        };

        store
            .submit(|tx| {
                tx.put::<ProjectTable>(&Project {
                    id: "project".into(),
                    worktree: "/workspace/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                })?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        let sessions = SessionStore::new(store.client());
        let source = json!({
            "anthropic": {
                "id": "anthropic",
                "name": "Synthetic",
                "env": [],
                "npm": "@ai-sdk/anthropic",
                "models": {
                    "fast-judge": {
                        "id": "fast-judge",
                        "name": "Fast Judge",
                        "release_date": "2026-01-01",
                        "attachment": false,
                        "reasoning": false,
                        "temperature": true,
                        "tool_call": true,
                        "limit": {"context": 100000, "output": 4096},
                        "cost": {"input": 1, "output": 2, "cache_read": 0.1, "cache_write": 1.25}
                    }
                }
            }
        });
        let mut catalog =
            Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
        let model_cfg = json!({
            "model": {"providerID": "anthropic", "model": "fast-judge"},
            "providers": {
                "anthropic": {
                    "package": "@ycoding-ai/ai/providers/anthropic",
                    "settings": {"apiKey": "synthetic-key", "baseURL": endpoint}
                }
            }
        });
        catalog
            .configure(&[parse_json(&model_cfg.to_string()).unwrap()])
            .unwrap();

        let models = Arc::new(Models {
            standalone: None,
            models: Arc::new(model::Resolver::new(catalog)),
            credentials: credential::Service::new(store.client()),
            auth: Default::default(),
            claude: None,
            store: sessions.clone(),
            settings: HelperSettings::default(),
        });
        let mut decision_agent = agent::empty("decision".into());
        decision_agent.hidden = true;
        decision_agent.system = Some(ycoding_core::resources::agent::prompts::DECISION.into());

        let feedback = Arc::new(Feedback::default().with_draw(draw));
        let service = Arc::new(decision::Service {
            generation: ycoding_core::generation_activity::Service::new(1, 1),
            clock: Arc::new(ycoding_core::session::runner::WallClock),
            store: sessions,
            agents: DomainState::new(agent::Service::new(vec![decision_agent])),
            models,
            executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
            flights: Default::default(),
            feedback: feedback.clone(),
        });
        let engine = DecisionEngine::new(service);

        Self {
            store,
            provider,
            engine,
            feedback,
            shutdown,
            server: Some(server),
        }
    }

    fn session(&self, id: &str) -> SessionId {
        let session_id = SessionId::new(id).unwrap();
        let autonomy = AutonomyState {
            permissions: DecisionMode::Manual,
            guardrails: DecisionMode::Manual,
            answers: DecisionMode::Manual,
            ..AutonomyState::default()
        };
        let row = Session {
            id: id.into(),
            project_id: "project".into(),
            workspace_id: None,
            parent_id: None,
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: "/workspace/project".into(),
            path: None,
            title: "workflow".into(),
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            revert: None,
            permission: None,
            autonomy: Some(autonomy.encode()),
            autonomy_revision: 1,
            orchestration_revision: 0,
            agent: Some("test".into()),
            model: Some(
                Document::from_domain(
                    &ycoding_schema::model::Ref::decode(
                        &parse_json(r#"{"providerID":"anthropic","id":"fast-judge"}"#).unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap(),
            ),
            profile_binding: None,
            daybreak: None,
            time_created: 1,
            time_updated: 1,
            time_archived: None,
            time_removed: None,
            time_active: None,
            time_pinned: None,
            time_suspended: None,
            usage_pruned_through: None,
            origin: None,
            scope: "bound".into(),
        };
        self.store
            .submit(move |tx| {
                tx.put::<SessionTable>(&row)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        session_id
    }

    fn calls(&self) -> usize {
        self.provider.seen.lock().unwrap().len()
    }
}

fn recall_candidate(id: &str, clear: bool, estimated_tokens: usize) -> RecallCandidate {
    RecallCandidate {
        keys: vec![id.into()],
        id: id.into(),
        title: id.into(),
        excerpt: "Excerpt".into(),
        freshness: "fresh".into(),
        trust: "trusted".into(),
        clear,
        estimated_tokens,
    }
}

impl Reply {
    fn from_ranking(name: &str, choices: &[&str], confidence: f64) -> Self {
        doc(json!([{
            "name": name, "type": "ranking", "answer": null, "choice": null, "score": null,
            "text": null, "confidence": confidence, "ranking": choices,
        }]))
    }
}

fn ranked(choices: &[&str], confidence: f64) -> Reply {
    Reply::from_ranking("recall", choices, confidence)
}

fn validate_ranking(world: &World, better: bool) {
    let cohort = world.feedback.rows().pop().unwrap().cohort;
    for index in 0..30 {
        let session = format!("ses_label_{index}");
        let active = world.feedback.ranks(Contest {
            identity: "training".into(),
            session: session.clone(),
            cohort: cohort.clone(),
            ranked_out: vec!["first".into()],
            usual_out: vec!["second".into()],
        });
        assert!(!active);
        assert!(world.feedback.needed(
            &session,
            &cohort.workflow,
            if better { "second" } else { "first" }
        ));
    }
    assert_eq!(
        world.feedback.rows()[0].policy,
        if better { Policy::On } else { Policy::Off }
    );
}

#[compio::test]
async fn recall_is_ranked_only_when_similar_matches_compete_for_the_budget() {
    let world = World::new(vec![
        ranked(&["late", "early", "middle"], 0.9),
        ranked(&["late", "early", "middle"], 0.9),
        ranked(&["late", "early", "middle"], 0.3),
    ])
    .await;
    let session = world.session("ses_recall");
    let cancel = Cancellation::default();
    let input = |key: &str, candidates| RecallAssessmentInput {
        workflow: decision::workflows::RECALL,
        query: "sandbox rules".into(),
        candidates,
        token_budget: 768,
        max_items: 3,
        invocation_key: Some(key.into()),
    };
    let competing = || {
        vec![
            recall_candidate("early", false, 200),
            recall_candidate("exact", true, 300),
            recall_candidate("middle", false, 200),
            recall_candidate("late", false, 200),
        ]
    };
    let retrieved = ["early", "exact", "middle", "late"];

    for (key, candidates) in [
        (
            "fits",
            vec![
                recall_candidate("early", false, 200),
                recall_candidate("late", false, 200),
            ],
        ),
        (
            "no-choice",
            vec![
                recall_candidate("early", false, 200),
                recall_candidate("late", false, 900),
            ],
        ),
        (
            "exact-only",
            vec![
                recall_candidate("early", true, 500),
                recall_candidate("late", true, 500),
            ],
        ),
    ] {
        let settled =
            assess_recall_candidates(&world.engine, &session, input(key, candidates), &cancel)
                .await;
        assert_eq!(settled.path, ExecutionPath::Deterministic);
        assert_eq!(settled.selected_ids, ["early", "late"]);
    }
    assert_eq!(world.calls(), 0);

    let shadow = assess_recall_candidates(
        &world.engine,
        &session,
        input("shadow", competing()),
        &cancel,
    )
    .await;
    assert_eq!(shadow.selected_ids, retrieved);
    validate_ranking(&world, true);
    let sure =
        assess_recall_candidates(&world.engine, &session, input("sure", competing()), &cancel)
            .await;
    assert_eq!(sure.selected_ids, ["exact", "late", "early", "middle"]);
    assert!(!sure.abstained);
    let unsure = assess_recall_candidates(
        &world.engine,
        &session,
        input("unsure", competing()),
        &cancel,
    )
    .await;
    assert_eq!(unsure.selected_ids, retrieved);
    assert!(unsure.abstained);
    assert_eq!(world.calls(), 3);
}

fn repository_memory(root: &filesystem_fixture::Fixture) -> Arc<MemoryService> {
    let path = root.0.clone();
    let git = path.join(".git");
    std::fs::create_dir(&git).unwrap();
    Arc::new(
        MemoryService::new(MemoryOptions {
            home: path.clone(),
            data: path.join("data"),
            directory: path.clone(),
            repository: Some(Repository {
                directory: path.clone(),
                common_directory: git,
                worktrees: vec![path.clone()],
            }),
            limits: Limits::default(),
        })
        .unwrap(),
    )
}

async fn recalled(
    world: &World,
    id: &str,
    read: &str,
    automatic_budget: usize,
    during: Option<fn(&std::path::Path, &Mutex<permission::Ruleset>)>,
) -> (Vec<String>, Vec<(String, Option<Rejection>)>) {
    let root = filesystem_fixture::Fixture::new();
    recalled_from(
        world,
        id,
        read,
        automatic_budget,
        during,
        repository_memory(&root),
    )
    .await
}

async fn recalled_from(
    world: &World,
    id: &str,
    read: &str,
    automatic_budget: usize,
    during: Option<fn(&std::path::Path, &Mutex<permission::Ruleset>)>,
    memory: Arc<MemoryService>,
) -> (Vec<String>, Vec<(String, Option<Rejection>)>) {
    let filler = "The operator confirms every planned step before the next window opens. ";
    for name in ["alpha", "bravo", "gamma"] {
        let body = format!(
            "vermillion readings, then kestrel readings, then basalt readings. {}Marker {name}.",
            filler.repeat(10)
        );
        memory
            .write(
                Scope::Repository,
                &format!("ops/{name}"),
                &format!("---\ntype: Reference\ntitle: Vermillion, kestrel and basalt {name}\ndescription: Vermillion kestrel basalt readings\ntags: [vermillion, kestrel, basalt]\n---\n{body}\n"),
                None,
                false,
            )
            .await
            .unwrap();
    }
    for index in 0..24 {
        memory
            .write(
                Scope::Repository,
                &format!("other/note{index}"),
                &format!("---\ntype: Reference\n---\nGarden diary entry {index} about tulips.\n"),
                None,
                false,
            )
            .await
            .unwrap();
    }
    let rules = Arc::new(Mutex::new(
        permission::Ruleset::decode(
            &parse_json(&format!(
                r#"[{{"action":"memory","resource":"*","effect":"allow"}},{{"action":"memory_read","resource":"*","effect":"{read}"}}]"#
            ))
            .unwrap(),
        )
        .unwrap(),
    ));
    *world.provider.during.lock().unwrap() = during.map(|change| {
        let memories = memory.status(Scope::Repository).unwrap().root;
        let rules = rules.clone();
        Box::new(move || change(&memories, &rules)) as Box<dyn FnOnce() + Send>
    });
    let recall = RecallContext {
        memory,
        permissions: Permissions::new(
            Authority {
                store: world.store.client(),
                agents: Arc::new(move |_| Some(("test".into(), rules.lock().unwrap().clone()))),
            },
            ProjectId::new("project").unwrap(),
            Arc::new(|_| Ok(())),
        ),
        ranking: Some(world.engine.clone()),
    };
    let prompt = "Which kestrel values belong with basalt when vermillion is reported tomorrow";
    let mut request = ycoding_ai::llm::Request::new(ycoding_ai::llm::Model {
        id: "fixture".into(),
        provider: ycoding_schema::provider::Id("fixture".into()),
        route: Arc::new(ycoding_ai::route::Route::openai_chat()),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    });
    request
        .messages
        .push(ycoding_ai::llm::Message::user(prompt));
    request.tools.push(ycoding_ai::llm::ToolDefinition {
        name: "memory".into(),
        description: "Read references".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let user = session_message::Info::decode(
        &parse_json(
            &json!({"type":"user","id":"msg_prompt","time":{"created":1,"consumed":2},"text":prompt})
                .to_string(),
        )
        .unwrap(),
    )
    .unwrap();
    let session = world.session(id);
    let appended = recall
        .append(
            &session,
            &"test".into(),
            &[user],
            &mut request,
            Window {
                input_limit: 100_000,
                automatic_budget,
            },
            &[],
        )
        .await;
    let charged = appended
        .items
        .iter()
        .filter(|item| item.stage == ycoding_schema::recall::Stage::Injected)
        .map(|item| item.tokens.unwrap().get() as usize)
        .sum::<usize>();
    let packed = request.messages[1..]
        .iter()
        .map(ycoding_core::session::recall::message_tokens)
        .sum::<usize>();
    assert_eq!(charged, packed);
    assert!(packed <= automatic_budget.min(1536));
    let text = request.messages[1..]
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ycoding_ai::llm::Part::Text(text) => text.text.to_utf8().ok(),
            _ => None,
        })
        .collect::<String>();
    let mut shown = ["alpha", "bravo", "gamma"]
        .into_iter()
        .filter_map(|name| Some((text.find(&format!("Marker {name}."))?, name.to_owned())))
        .collect::<Vec<_>>();
    shown.sort();
    (
        shown.into_iter().map(|(_, name)| name).collect(),
        appended
            .items
            .iter()
            .map(|item| (item.id.to_utf8().unwrap(), item.rejection))
            .collect(),
    )
}

#[compio::test]
async fn a_prompt_receives_the_ranked_memories_and_keeps_the_usual_order_when_ranking_fails() {
    let world = World::new(vec![
        ranked(&["2", "0", "1"], 0.9),
        ranked(&["2", "0", "1"], 0.9),
    ])
    .await;
    let (initial, _) = recalled(&world, "ses_shadow", "allow", 768, None).await;
    assert_eq!(initial, ["alpha", "bravo"]);
    assert_eq!(world.feedback.rows()[0].policy, Policy::Trial);
    validate_ranking(&world, true);
    let (shown, items) = recalled(&world, "ses_ranked", "allow", 768, None).await;
    assert_eq!(shown, ["gamma", "alpha"], "{items:?}");
    assert!(items.contains(&("ops/bravo".to_owned(), Some(Rejection::OverBudget))));
    assert_eq!(world.calls(), 2);

    let world = World::new(vec![
        Reply::Http(500, r#"{"error":"boom"}"#),
        Reply::Http(500, r#"{"error":"boom"}"#),
    ])
    .await;
    let (shown, items) = recalled(&world, "ses_failed", "allow", 768, None).await;
    assert_eq!(shown, ["alpha", "bravo"], "{items:?}");
    assert_eq!(world.calls(), 1);

    let world = World::new(vec![]).await;
    let (shown, items) = recalled(&world, "ses_fits", "allow", 2048, None).await;
    assert_eq!(shown, ["alpha", "bravo", "gamma"], "{items:?}");
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|(_, rejection)| rejection.is_none()));
    assert_eq!(world.calls(), 0);
    let (shown, items) = recalled(&world, "ses_denied", "deny", 768, None).await;
    assert!(shown.is_empty() && items.is_empty(), "{items:?}");
    assert_eq!(world.calls(), 0);
}

#[compio::test]
async fn a_memory_changed_or_forbidden_while_the_ranking_runs_is_never_shown() {
    let order = || vec![ranked(&["2", "0", "1"], 0.9), ranked(&["2", "0", "1"], 0.9)];
    let world = World::new(order()).await;
    let _ = recalled(&world, "ses_unlabelled", "allow", 768, None).await;
    validate_ranking(&world, true);
    let (shown, items) = recalled(
        &world,
        "ses_changed",
        "allow",
        768,
        Some(|memories, _| {
            let file = memories.join("ops/gamma.md");
            let changed = std::fs::read_to_string(&file).unwrap() + "Corrected.\n";
            std::fs::write(file, changed).unwrap();
        }),
    )
    .await;
    assert!(shown.is_empty(), "{shown:?} {items:?}");
    assert_eq!(world.calls(), 2);

    let world = World::new(order()).await;
    let _ = recalled(&world, "ses_unlabelled", "allow", 768, None).await;
    validate_ranking(&world, true);
    let (shown, items) = recalled(
        &world,
        "ses_forbidden",
        "allow",
        768,
        Some(|_, rules| {
            *rules.lock().unwrap() = permission::Ruleset::decode(
                &parse_json(r#"[{"action":"memory_read","resource":"*","effect":"deny"}]"#)
                    .unwrap(),
            )
            .unwrap();
        }),
    )
    .await;
    assert!(shown.is_empty(), "{shown:?} {items:?}");

    let world = World::new(order()).await;
    let _ = recalled(&world, "ses_unlabelled", "allow", 768, None).await;
    validate_ranking(&world, true);
    let (shown, items) = recalled(
        &world,
        "ses_unrelated",
        "allow",
        768,
        Some(|memories, _| {
            std::fs::write(
                memories.join("other/note0.md"),
                "---\ntype: Reference\n---\nGarden diary entry about roses.\n",
            )
            .unwrap();
        }),
    )
    .await;
    assert_eq!(shown, ["gamma", "alpha"], "{items:?}");
}

struct Saved {
    lessons: Vec<Lesson>,
    assigned: Mutex<Vec<Assignment>>,
    transitions: Mutex<Vec<Transport>>,
    withheld: bool,
}

impl Lessons for Saved {
    fn eligible<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a Event,
    ) -> LessonFuture<'a, Vec<Lesson>> {
        assert_eq!(scope.family, &event.session);
        assert_eq!(scope.session, &event.session);
        assert_eq!(event.tool, "flaky");
        Box::pin(async move { self.lessons.clone() })
    }

    fn assign<'a>(
        &'a self,
        _: LessonScope<'a>,
        _: &'a Event,
        fitting: &'a [Delivery],
    ) -> LessonFuture<'a, Vec<Assignment>> {
        Box::pin(async move {
            assert!(fitting.iter().all(|entry| !entry.withheld));
            let rows = fitting
                .iter()
                .map(|entry| Assignment {
                    id: entry.id.clone(),
                    revision: entry.revision.clone(),
                    withheld: self.withheld,
                    trial: format!("trial-{}", entry.id),
                })
                .collect::<Vec<_>>();
            self.assigned.lock().unwrap().extend_from_slice(&rows);
            rows
        })
    }

    fn restore<'a>(
        &'a self,
        _: LessonScope<'a>,
        id: &'a str,
        revision: &'a str,
    ) -> LessonFuture<'a, Option<(Lesson, Assignment)>> {
        Box::pin(async move {
            let assigned = self
                .assigned
                .lock()
                .unwrap()
                .iter()
                .find(|entry| entry.id == id && entry.revision == revision)?
                .clone();
            let mut lesson = self
                .lessons
                .iter()
                .find(|entry| entry.id == id && entry.revision == revision)?
                .clone();
            lesson.withheld = assigned.withheld;
            Some((lesson, assigned))
        })
    }

    fn transition<'a>(
        &'a self,
        rows: &'a [Assignment],
        _: &'a str,
        state: Transport,
    ) -> LessonFuture<'a, bool> {
        Box::pin(async move {
            assert_eq!(rows, self.assigned.lock().unwrap().as_slice());
            self.transitions.lock().unwrap().push(state);
            true
        })
    }
}

impl ycoding_core::harness::Events for Saved {
    fn emit(&self, _: ycoding_core::harness::Event) {
        panic!("a failure without recovery cannot teach a lesson")
    }
}

impl ycoding_core::harness::Reflector for Saved {
    fn request(&self, _: &str, _: &ycoding_core::harness::Trigger) -> String {
        panic!("no contrast")
    }
    fn reflect<'a>(
        &'a self,
        _: &'a SessionId,
        _: &'a str,
        _: String,
    ) -> ycoding_core::harness::Pending<'a, Option<ycoding_core::harness::engine::Reflection>> {
        panic!("no contrast")
    }
}

#[compio::test]
async fn a_failed_command_receives_the_best_ranked_lessons_and_withheld_ones_stay_withheld() {
    use ycoding_core::{
        harness::{Engine, Ledger},
        resources::config::{Configuration, LoadOptions},
        session::{
            run_coordinator::Coordinator,
            runner::{Local, WallClock, harness_hooks::Hooks},
        },
        tools::registry::Failure,
    };
    const ERROR: &str = "error: linker `cobalt-ld` not found";
    for withheld in [false, true] {
        let root = filesystem_fixture::Fixture::new();
        let db = flow::Root::new();
        let world = World::in_store(
            vec![ranked(&["2", "0", "1"], 0.9)],
            |_| true,
            flow::file_store(&db),
        )
        .await;
        let client = world.store.client();
        let directory = root.0.to_str().unwrap();
        let mut row = flow::record("ses_one");
        row.directory = directory.into();
        client
            .submit(move |tx| SessionTable::put(tx, &row))
            .unwrap()
            .await
            .unwrap();
        let session = SessionId::new("ses_one").unwrap();
        let memory = repository_memory(&root);
        let configuration = Configuration::load(LoadOptions {
            roots: Roots::development(&root.0).unwrap(),
            directory: root.0.clone(),
            project: false,
            file: None,
            content: Some(r#"{"harness":{"enabled":true}}"#.into()),
            env: Default::default(),
        })
        .unwrap();
        assert!(configuration.diagnostics.is_empty());
        let mut agent = agent::empty("build".into());
        agent.permissions = permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let rules = agent.permissions.clone();
        let recall = RecallContext {
            permissions: Permissions::new(
                Authority {
                    store: client.clone(),
                    agents: Arc::new(move |_| Some(("build".into(), rules.clone()))),
                },
                ProjectId::new("prj_one").unwrap(),
                Arc::new(|_| Ok(())),
            ),
            memory: memory.clone(),
            ranking: Some(world.engine.clone()),
        };
        let saved = Arc::new(Saved {
            lessons: ["first", "second", "third", "fourth"]
                .into_iter()
                .map(|id| Lesson {
                    id: id.into(),
                    revision: "1".into(),
                    title: format!("Lesson {id}"),
                    text: format!("Guidance {id}. {}", "Review build inputs. ".repeat(80)),
                    tool: Some("flaky".into()),
                    error: NormalizedError::of(ERROR),
                    path: None,
                    withheld: id == "second",
                })
                .collect(),
            assigned: Mutex::default(),
            transitions: Mutex::default(),
            withheld,
        });
        let tools = flow::registry();
        let fixture = tool_fixture::ToolFixture::new();
        let failed = DynamicTool::new(
            "Run build",
            parse_json(r#"{"type":"object"}"#).unwrap(),
            None,
            None,
            |_, _| Box::pin(async { Err(Failure::message(ERROR)) }),
        );
        let _registration = tools
            .register(
                vec![
                    ("flaky".into(), Arc::new(failed)),
                    (
                        "memory".into(),
                        Arc::new(ycoding_core::tools::builtin::memory::Memory {
                            service: memory,
                            sessions: None,
                            policy: fixture.policy.clone(),
                        }),
                    ),
                ],
                Options::direct(),
            )
            .unwrap();
        let (endpoint, requests, mut server) =
            flow::server(vec![flow::tool_reply("flaky", "{}"), flow::TEXT]).await;
        let mut services = flow::services(
            &client,
            flow::make_catalog(&endpoint),
            vec![agent],
            tools,
            Arc::new(WallClock),
            directory,
            None,
        );
        services.configuration = Some(Arc::new(configuration));
        let sessions = services.store.clone();
        let local = Local::new(services).with_recall(recall);
        let mut hooks = Hooks::new(Engine::new(
            Arc::new(Ledger::new(root.0.join("harness"))),
            saved.clone(),
            saved.clone(),
        ));
        hooks.lessons = Some(saved.clone());
        assert!(local.install_harness(hooks));
        flow::admit(&sessions, "ses_one", "build", "Run the build", "steer").await;
        let coordinator = Coordinator::new(Arc::new(local));
        ycoding_core::exec::timeout(
            std::time::Duration::from_secs(15),
            coordinator.run(&session),
        )
        .await
        .unwrap()
        .unwrap();
        server.abort();
        let first = ycoding_schema::stringify_json(&requests.try_recv().unwrap());
        let text = ycoding_schema::stringify_json(&requests.try_recv().unwrap());
        assert!(!first.contains("Guidance fourth."));
        assert_eq!(
            text.matches("Guidance fourth.").count(),
            usize::from(!withheld)
        );
        for hidden in ["first", "second", "third"] {
            assert!(!text.contains(&format!("Guidance {hidden}.")));
        }
        let assignments = saved.assigned.lock().unwrap();
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments[0].id, "fourth");
        assert_eq!(assignments[0].withheld, withheld);
        assert!(
            saved
                .transitions
                .lock()
                .unwrap()
                .contains(&Transport::Confirmed)
        );
        assert_eq!(world.calls(), 1);
        let sent = world.provider.seen.lock().unwrap()[0].to_string();
        for shown in ["first", "third", "fourth"] {
            assert!(sent.contains(&format!("Guidance {shown}.")));
        }
        for hidden in ["withheld", "Lesson second", "Guidance second"] {
            assert!(!sent.contains(hidden));
        }
        fixture.cleanup();
    }
}

async fn searched(world: &World, session: &str, codes: &[&str]) -> Vec<Value> {
    world.session(session);
    let roots = Roots::development(&std::env::temp_dir().join(session)).unwrap();
    let registry = Registry::new(
        Arc::new(ToolOutputs::new(&roots)),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    );
    registry.set_search_ranking(world.engine.clone());
    let tool = |description: &str| {
        Arc::new(DynamicTool::new(
            description,
            ycoding_schema::JsonValue::Null,
            None,
            None,
            |input, _| {
                Box::pin(async {
                    Ok(ycoding_ai::llm::ToolOutput {
                        structured: input,
                        content: Vec::new(),
                    })
                })
            },
        )) as Arc<dyn Tool>
    };
    let _tools = registry
        .register(
            vec![
                ("alpha".into(), tool("Handles invoice records")),
                ("beta".into(), tool("Handles invoice records")),
                ("blocked".into(), tool("Handles invoice records")),
                ("gamma".into(), tool("Handles invoice records")),
                ("invoice".into(), tool("Opens one invoice")),
            ],
            Options {
                namespace: Some("books".into()),
                codemode: true,
            },
        )
        .unwrap();
    let _memory = registry
        .register(
            vec![(
                "memory".into(),
                Arc::new(DynamicTool::new(
                    "Read references",
                    parse_json(r#"{"type":"object"}"#).unwrap(),
                    None,
                    None,
                    |input, _| {
                        Box::pin(async {
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: input,
                                content: Vec::new(),
                            })
                        })
                    },
                )) as Arc<dyn Tool>,
            )],
            Options {
                namespace: None,
                codemode: true,
            },
        )
        .unwrap();
    let tools = registry.materialize(&[permission::Rule {
        action: "books_blocked".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    }]);
    let mut results = Vec::new();
    for code in codes {
        let output = tools
            .invoke(
                "execute",
                parse_json(&json!({ "code": code }).to_string()).unwrap(),
                ToolContext::new(session, "test", "msg_search", "call_search").unwrap(),
            )
            .await
            .unwrap()
            .output
            .unwrap();
        let ToolContent::Text(text) = &output.content[0] else {
            panic!("expected text");
        };
        results.push(serde_json::from_str(&text.text.to_utf8().unwrap()).unwrap());
    }
    results
}

const FIRST_PAGE: &str =
    "return (await search({ query: 'invoice', limit: 2 })).items.map(item => item.path)";
const SECOND_PAGE: &str =
    "return (await search({ query: 'invoice', limit: 2, offset: 2 })).items.map(item => item.path)";
const EVERYTHING: &str = "return (await search({ query: 'invoice' })).items.map(item => item.path)";

#[compio::test]
async fn tool_search_ranks_equal_matches_only_when_they_do_not_fit_the_page() {
    let world = World::new(vec![
        Reply::from_ranking("tools", &["2", "0", "1"], 0.9),
        Reply::from_ranking("tools", &["2", "0", "1"], 0.9),
    ])
    .await;
    assert_eq!(
        searched(&world, "ses_shadow_tools", &[FIRST_PAGE]).await,
        [json!(["tools.books.invoice", "tools.books.alpha"])]
    );
    validate_ranking(&world, true);
    let pages = searched(
        &world,
        "ses_tool_search",
        &[EVERYTHING, FIRST_PAGE, SECOND_PAGE],
    )
    .await;
    assert_eq!(
        pages,
        [
            json!([
                "tools.books.invoice",
                "tools.books.alpha",
                "tools.books.beta",
                "tools.books.gamma"
            ]),
            json!(["tools.books.invoice", "tools.books.gamma"]),
            json!(["tools.books.alpha", "tools.books.beta"]),
        ]
    );
    assert_eq!(world.calls(), 2);
    let sent = world.provider.seen.lock().unwrap()[0].to_string();
    assert!(!sent.contains("blocked"), "{sent}");
}

#[compio::test]
async fn tool_search_keeps_the_usual_order_when_the_ranking_is_unsure() {
    let world = World::new(vec![Reply::from_ranking("tools", &["2", "0", "1"], 0.2)]).await;
    let pages = searched(&world, "ses_tool_search_unsure", &[FIRST_PAGE]).await;
    assert_eq!(pages, [json!(["tools.books.invoice", "tools.books.alpha"])]);
}

#[compio::test]
async fn a_control_session_keeps_the_usual_order_and_a_tool_it_left_out_counts_when_used() {
    let ranking = || vec![Reply::from_ranking("tools", &["2", "0", "1"], 0.9)];
    let use_beta = "return await tools.books.beta({})";
    for (ranked, first, needed) in [
        (true, json!(["tools.books.invoice", "tools.books.gamma"]), 1),
        (
            false,
            json!(["tools.books.invoice", "tools.books.alpha"]),
            1,
        ),
    ] {
        let world = World::drawn(
            ranking().into_iter().chain(ranking()).collect(),
            move |_| ranked,
        )
        .await;
        let _ = searched(&world, "ses_initial", &[FIRST_PAGE]).await;
        validate_ranking(&world, true);
        let pages = searched(
            &world,
            "ses_tool_feedback",
            &[FIRST_PAGE, use_beta, use_beta],
        )
        .await;
        assert_eq!(pages[0], first);
        assert_eq!(world.calls(), 2);
        let rows = world.feedback.rows();
        let used = if ranked {
            rows[0].ranked
        } else {
            rows[0].usual
        };
        let other = if ranked {
            rows[0].usual
        } else {
            rows[0].ranked
        };
        assert_eq!(
            (used.sessions, used.needed, other.sessions, other.needed),
            (1, needed, 1, needed)
        );
    }
}

#[compio::test]
async fn a_disabled_ranking_skips_only_the_decision_model_that_lost_the_comparison() {
    let replies = || {
        vec![
            ranked(&["late", "early"], 0.95),
            ranked(&["late", "early"], 0.95),
        ]
    };
    for same_model in [true, false] {
        let world = World::drawn(replies(), |session| !session.starts_with("ses_usual_")).await;
        let session = world.session("ses_rank");
        let input = || RecallAssessmentInput {
            workflow: decision::workflows::RECALL,
            query: "sandbox rules".into(),
            candidates: vec![
                recall_candidate("early", false, 200),
                recall_candidate("late", false, 200),
            ],
            token_budget: 200,
            max_items: 1,
            invocation_key: None,
        };
        let cancel = Cancellation::default();
        let initial = assess_recall_candidates(&world.engine, &session, input(), &cancel).await;
        assert_eq!(initial.selected_ids, ["early", "late"]);
        let mut cohort = world.feedback.rows().pop().unwrap().cohort;
        if !same_model {
            cohort.model = "anthropic/old-judge".into();
        }
        for index in 0..30 {
            let name = format!("ses_comparison_{index}");
            assert!(!world.feedback.ranks(Contest {
                identity: "competition".into(),
                session: name.clone(),
                cohort: cohort.clone(),
                ranked_out: vec!["useful".into()],
                usual_out: vec!["unneeded".into()]
            }));
            assert!(
                world
                    .feedback
                    .needed(&name, decision::workflows::RECALL, "useful")
            );
        }
        assert!(world.feedback.off(&cohort));
        let next = assess_recall_candidates(&world.engine, &session, input(), &cancel).await;
        if same_model {
            assert_eq!(world.feedback.rows()[0].policy, Policy::Off);
            assert_eq!(next.selected_ids, ["early", "late"]);
            assert_eq!(world.calls(), 1);
        } else {
            assert_eq!(next.selected_ids, ["early", "late"]);
            assert_eq!(world.calls(), 2);
        }
    }
}

#[compio::test]
async fn a_memory_the_ranking_left_out_counts_when_it_is_read_later() {
    let world = World::new(vec![
        ranked(&["2", "0", "1"], 0.9),
        ranked(&["2", "0", "1"], 0.9),
    ])
    .await;
    let _ = recalled(&world, "ses_unlabelled", "allow", 768, None).await;
    validate_ranking(&world, true);
    let session = "ses_memory_feedback";
    let root = filesystem_fixture::Fixture::new();
    let memory = repository_memory(&root);
    let (shown, _) = recalled_from(&world, session, "allow", 768, None, memory.clone()).await;
    assert_eq!(shown, ["gamma", "alpha"]);
    let needed = || world.feedback.rows()[0].ranked.needed;
    searched(
        &world,
        "ses_memory_feedback",
        &[
            "return await tools.memory({ action: 'read', id: 'ops/gamma' })",
            "return await tools.memory({ action: 'search', id: 'ops/bravo' })",
        ],
    )
    .await;
    assert_eq!(needed(), 0);
    searched(
        &world,
        "ses_memory_feedback",
        &["return await tools.memory({ action: 'read', id: 'ops/bravo' })"],
    )
    .await;
    assert_eq!(
        needed(),
        0,
        "an unanchored tool named memory is not a read receipt"
    );
    let registry = Registry::new(
        Arc::new(ToolOutputs::new(&Roots::development(&root.0).unwrap())),
        None,
        Default::default(),
        Arc::new(|a, b| a.cmp(b)),
    );
    registry.set_search_ranking(world.engine.clone());
    let authority = Authority {
        store: world.store.client(),
        agents: Arc::new(move |_| {
            Some((
                "test".into(),
                vec![permission::Rule {
                    action: "*".into(),
                    resource: "*".into(),
                    effect: permission::Effect("allow".into()),
                }],
            ))
        }),
    };
    let policy = Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
        permissions: Permissions::new(
            authority.clone(),
            ProjectId::new("project").unwrap(),
            Arc::new(|_| Ok(())),
        ),
        guardrails: ycoding_core::process::guardrails::Guardrails::new(
            authority,
            ycoding_core::process::guardrails::Settings {
                workdir: root.0.to_string_lossy().as_ref().into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Default::default(),
            },
            Arc::new(|_| Ok(())),
        ),
    });
    let _memory = registry
        .register(
            vec![(
                "memory".into(),
                Arc::new(ycoding_core::tools::builtin::memory::Memory {
                    service: memory,
                    sessions: None,
                    policy,
                }),
            )],
            Options::direct(),
        )
        .unwrap();
    let tools = registry.materialize(&[]);
    let invoke = async |code: &str, call: &str| {
        let mut context = ToolContext::new(session, "test", "msg_search", call).unwrap();
        context.attribution = ycoding_core::session::usage_attribution::Attribution::Anchored(
            ycoding_schema::usage_anchor::Ref {
                session_id: context.session_id.clone(),
                input_id: session_message::Id::new("msg_prompt").unwrap(),
            },
        );
        let settled = tools
            .invoke(
                "execute",
                parse_json(&json!({"code":code}).to_string()).unwrap(),
                context,
            )
            .await
            .unwrap();
        assert!(settled.error.is_none());
        let outcome: Value = serde_json::from_str(&ycoding_schema::stringify_json(
            &settled.output.unwrap().structured,
        ))
        .unwrap();
        assert_eq!(outcome["toolCalls"][0]["status"], "completed");
    };
    invoke(
        "return await tools.memory({ action: 'read', id: 'ops/gamma' })",
        "call_shown",
    )
    .await;
    invoke(
        "return await tools.memory({ action: 'search', query: 'ops/bravo' })",
        "call_search",
    )
    .await;
    assert_eq!(needed(), 0);
    invoke(
        "return await tools.memory({ action: 'read', id: 'ops/bravo' })",
        "call_omitted",
    )
    .await;
    assert_eq!(needed(), 1);
}

#[compio::test]
async fn the_labelled_examples_compare_the_usual_order_with_the_ranking_on_held_out_tasks() {
    let set: Value =
        serde_json::from_str(include_str!("fixtures/decision-ranking-evaluation.json")).unwrap();
    let examples = set["examples"].as_array().unwrap();
    let mut counts = std::collections::BTreeMap::<bool, [usize; 3]>::new();
    let mut squared = 0.0;
    let mut bins = [(0usize, 0usize, 0.0); 5];
    let mut held_tasks = std::collections::BTreeSet::new();
    let mut raw_hits = 0usize;
    let mut cohort = None;
    let training = ["calibration-a", "calibration-b", "calibration-c"];
    for example in examples {
        let names = example["candidates"].as_array().unwrap();
        let ranking = example["ranking"]
            .as_array()
            .unwrap()
            .iter()
            .map(|place| names[place.as_u64().unwrap() as usize].as_str().unwrap())
            .collect::<Vec<_>>();
        let confidence = example["confidence"].as_f64().unwrap();
        let task = example["session"].as_str().unwrap();
        let held_out = task[1..].parse::<u32>().unwrap().is_multiple_of(2);
        let world = World::new(vec![
            ranked(&[training[2], training[0], training[1]], 0.95),
            ranked(&ranking, confidence),
        ])
        .await;
        let shadow = assess_recall_candidates(
            &world.engine,
            &world.session("ses_calibration"),
            RecallAssessmentInput {
                workflow: decision::workflows::RECALL,
                query: "training only".into(),
                candidates: training
                    .into_iter()
                    .map(|id| recall_candidate(id, false, 100))
                    .collect(),
                token_budget: 200,
                max_items: 3,
                invocation_key: Some("initial".into()),
            },
            &Cancellation::default(),
        )
        .await;
        assert_eq!(shadow.selected_ids, training);
        assert_eq!(shadow.path, ExecutionPath::Deterministic);
        let initial = world.provider.seen.lock().unwrap()[0].to_string();
        assert!(training.iter().all(|id| initial.contains(id)));
        assert!(ranking.iter().all(|id| !initial.contains(id)));
        assert!(!initial.contains(example["query"].as_str().unwrap()));
        validate_ranking(&world, true);
        let outcome = assess_recall_candidates(
            &world.engine,
            &world.session(&format!("ses_example_{task}")),
            RecallAssessmentInput {
                workflow: decision::workflows::RECALL,
                query: example["query"].as_str().unwrap().into(),
                candidates: names
                    .iter()
                    .map(|name| recall_candidate(name.as_str().unwrap(), false, 100))
                    .collect(),
                token_budget: 200,
                max_items: 3,
                invocation_key: None,
            },
            &Cancellation::default(),
        )
        .await;
        assert_eq!(world.calls(), 2);
        let evaluated = world.provider.seen.lock().unwrap()[1].to_string();
        assert!(training.iter().all(|id| !evaluated.contains(id)));
        assert!(ranking.iter().all(|id| evaluated.contains(id)));
        let rows = world.feedback.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].policy, Policy::On);
        assert_eq!(rows[0].decisions, 2);
        assert_eq!(rows[0].cohort.workflow, decision::workflows::RECALL);
        assert_eq!(rows[0].cohort.model, "anthropic/fast-judge");
        assert!(!rows[0].cohort.version.is_empty());
        assert_eq!(
            cohort.get_or_insert_with(|| rows[0].cohort.clone()),
            &rows[0].cohort
        );
        let useful = example["useful"].as_str().unwrap();
        let count = counts.entry(held_out).or_default();
        count[0] += 1;
        count[1] += usize::from(names[..2].iter().any(|name| name == useful));
        count[2] += usize::from(outcome.selected_ids[..2].iter().any(|name| name == useful));
        if held_out {
            held_tasks.insert(task);
            let bin = &mut bins[((confidence * 5.0) as usize).min(4)];
            bin.0 += 1;
            bin.1 += usize::from(ranking[..2].contains(&useful));
            bin.2 += confidence;
            raw_hits += usize::from(ranking[..2].contains(&useful));
            let right = f64::from(u8::from(ranking[..2].contains(&useful)));
            squared += (confidence - right).powi(2);
        }
    }
    let [total, usual, ranking] = counts[&true];
    let cohort = cohort.unwrap();
    println!(
        "held-out synthetic recall: {} tasks, {total} labels, usual order {usual}, raw helper {raw_hits}, applied ranking {ranking}, Brier {:.3}, uncalibrated below 30 labels; workflow {}, model {}, question version {}",
        held_tasks.len(),
        squared / total as f64,
        cohort.workflow,
        cohort.model,
        cohort.version,
    );
    for (bin, (n, right, confidence)) in
        bins.into_iter().enumerate().filter(|(_, (n, _, _))| *n > 0)
    {
        println!(
            "confidence {}–{}%: mean {:.3}, observed {right}/{n}",
            bin * 20,
            (bin + 1) * 20,
            confidence / n as f64
        );
    }
    assert_eq!(
        (held_tasks.len(), raw_hits, bins[4].0, bins[4].1),
        (3, 6, 6, 6)
    );
    assert!((squared / total as f64 - 0.016_983_333_333_333_333).abs() < 1e-12);
    assert_eq!(
        held_tasks,
        std::collections::BTreeSet::from(["t2", "t4", "t6"])
    );
    assert_eq!(counts[&true], [6, 3, 6]);
    assert_eq!(counts[&false], [6, 3, 5]);
}

#[compio::test]
async fn a_child_model_comparison_records_which_model_each_order_would_have_left_out() {
    let models = ["openai/large", "openai/small"].map(|name| ModelCandidate {
        name: name.into(),
        facts: "context 100000 tokens".into(),
    });
    for (name, reply, compared) in [
        (
            "clear",
            Reply::from_ranking("models", &["1", "0"], 0.95),
            true,
        ),
        (
            "unsure",
            Reply::from_ranking("models", &["1", "0"], 0.2),
            false,
        ),
        ("refused", Reply::Http(400, "{}"), false),
    ] {
        let world = World::new(vec![reply]).await;
        let child = world.session("ses_child");
        watch_child_model(&world.engine, &child, "Review the parser", &models).await;
        assert_eq!(world.calls(), 1, "{name}");
        assert_eq!(
            world
                .feedback
                .needed("ses_child", CHILD_MODEL, "openai/small"),
            compared,
            "{name}"
        );
        let rows = world.feedback.rows();
        let arms = rows
            .iter()
            .find(|row| row.cohort.workflow == CHILD_MODEL)
            .map(|row| (row.ranked, row.usual));
        if compared {
            let (ranked, usual) = arms.unwrap();
            assert_eq!((ranked.sessions, ranked.needed), (1, 0), "{name}");
            assert_eq!((usual.sessions, usual.needed), (1, 1), "{name}");
        } else {
            assert!(
                arms.is_none_or(|(ranked, usual)| ranked.sessions + usual.sessions == 0),
                "{name}"
            );
        }
    }
}

#[compio::test]
async fn a_withdrawn_or_replaced_reference_cannot_train_either_recall_order() {
    for denied in [true, false] {
        let world = World::new(vec![ranked(&["2", "0", "1"], 0.9)]).await;
        let change: fn(&std::path::Path, &Mutex<permission::Ruleset>) = if denied {
            |_, rules| {
                *rules.lock().unwrap() = permission::Ruleset::decode(
                    &parse_json(r#"[{"action":"memory_read","resource":"*","effect":"deny"}]"#)
                        .unwrap(),
                )
                .unwrap();
            }
        } else {
            |root, _| {
                std::fs::write(
                    root.join("ops/gamma.md"),
                    "---\ntype: Reference\n---\nA different topic.",
                )
                .unwrap()
            }
        };
        let (shown, _) = recalled(&world, "ses_withdrawn", "allow", 768, Some(change)).await;
        if denied {
            assert!(shown.is_empty())
        } else {
            assert_eq!(shown, ["alpha", "bravo"])
        }
        assert_eq!(world.calls(), 1);
        let row = world.feedback.rows().pop().unwrap();
        assert_eq!(
            row.unknown, 0,
            "an unusable comparison is not an unlabelled contest"
        );
        assert!(
            !world
                .feedback
                .needed("ses_withdrawn", decision::workflows::RECALL, "ops/gamma")
        );
        assert_eq!(world.feedback.rows()[0].policy, Policy::Trial);
    }
}

#[compio::test]
async fn a_prompt_scopes_omitted_reads_use_and_verified_outcomes_independently() {
    use ycoding_core::session::usage_attribution::Attribution;
    use ycoding_store::session::{NewEvent, append};
    let world = World::new(vec![ranked(&["2", "0", "1"], 0.9)]).await;
    let session = "ses_local_outcome";
    let owner = world.session(session);
    let root = filesystem_fixture::Fixture::new();
    let registry = Registry::new(
        Arc::new(ToolOutputs::new(&Roots::development(&root.0).unwrap())),
        None,
        Default::default(),
        Arc::new(|a, b| a.cmp(b)),
    );
    registry.set_search_ranking(world.engine.clone());
    let memory = Arc::new(
        MemoryService::new(MemoryOptions {
            directory: root.0.clone(),
            home: root.0.clone(),
            data: root.0.join("data"),
            repository: Some(Repository {
                directory: root.0.clone(),
                common_directory: root.0.join(".git"),
                worktrees: vec![root.0.clone()],
            }),
            limits: Limits::default(),
        })
        .unwrap(),
    );
    std::fs::create_dir(root.0.join(".git")).unwrap();
    for name in ["alpha", "bravo", "gamma"] {
        let body = format!(
            "vermillion readings, then kestrel readings, then basalt readings. {}Marker {name}.",
            "The operator confirms every planned step before the next window opens. ".repeat(10)
        );
        memory.write(Scope::Repository,&format!("ops/{name}"),&format!("---\ntype: Reference\ntitle: Vermillion, kestrel and basalt {name}\ndescription: Vermillion kestrel basalt readings\ntags: [vermillion, kestrel, basalt]\n---\n{body}\n"),None,false).await.unwrap();
    }
    for index in 0..24 {
        memory
            .write(
                Scope::Repository,
                &format!("other/note{index}"),
                &format!("---\ntype: Reference\n---\nGarden diary entry {index} about tulips.\n"),
                None,
                false,
            )
            .await
            .unwrap();
    }
    let authority = Authority {
        store: world.store.client(),
        agents: Arc::new(move |_| {
            Some((
                "test".into(),
                vec![permission::Rule {
                    action: "*".into(),
                    resource: "*".into(),
                    effect: permission::Effect("allow".into()),
                }],
            ))
        }),
    };
    let policy = Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
        permissions: Permissions::new(
            authority.clone(),
            ProjectId::new("project").unwrap(),
            Arc::new(|_| Ok(())),
        ),
        guardrails: ycoding_core::process::guardrails::Guardrails::new(
            authority,
            ycoding_core::process::guardrails::Settings {
                workdir: root.0.to_string_lossy().as_ref().into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Default::default(),
            },
            Arc::new(|_| Ok(())),
        ),
    });
    let recall = RecallContext {
        memory: memory.clone(),
        permissions: policy.permissions.clone(),
        ranking: Some(world.engine.clone()),
    };
    let _memory = registry
        .register(
            vec![(
                "memory".into(),
                Arc::new(ycoding_core::tools::builtin::memory::Memory {
                    service: memory.clone(),
                    sessions: None,
                    policy,
                }),
            )],
            Options::direct(),
        )
        .unwrap();
    let tools = registry.materialize(&[]);
    let prompt = "Which kestrel values belong with basalt when vermillion is reported tomorrow";
    let mut request = ycoding_ai::llm::Request::new(ycoding_ai::llm::Model {
        id: "fixture".into(),
        provider: ycoding_schema::provider::Id("fixture".into()),
        route: Arc::new(ycoding_ai::route::Route::openai_chat()),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    });
    request
        .messages
        .push(ycoding_ai::llm::Message::user(prompt));
    request.tools = tools.definitions.clone();
    let user = |id: &str, text: &str| {
        session_message::Info::decode(
            &parse_json(
                &json!({"type":"user","id":id,"time":{"created":1,"consumed":2},"text":text})
                    .to_string(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let input = user("msg_prompt", prompt);
    let window = Window {
        input_limit: 100_000,
        automatic_budget: 768,
    };
    let appended = recall
        .append(
            &owner,
            &"test".into(),
            std::slice::from_ref(&input),
            &mut request,
            window,
            &[],
        )
        .await;
    assert!(appended.injected);
    assert_eq!(
        appended
            .items
            .iter()
            .filter(|item| item.rejection.is_none())
            .map(|item| item.id.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["ops/alpha", "ops/bravo"]
    );
    assert_eq!(world.feedback.rows()[0].unknown, 1);
    let read = async |name: &str, input: &str| {
        let mut context = ToolContext::new(session, "test", "msg_read", "call_read").unwrap();
        context.attribution = Attribution::Anchored(ycoding_schema::usage_anchor::Ref {
            session_id: context.session_id.clone(),
            input_id: session_message::Id::new(input).unwrap(),
        });
        let result = tools
            .invoke(
                "memory",
                parse_json(&json!({"action":"read","id":format!("ops/{name}")}).to_string())
                    .unwrap(),
                context,
            )
            .await
            .unwrap();
        assert!(result.error.is_none());
    };
    read("gamma", "msg_unrelated").await;
    assert_eq!(
        world.feedback.rows()[0].usual.needed,
        0,
        "unrelated prompts cannot label a comparison"
    );
    let receipt = |input: &str| {
        let input = input.to_owned();
        world.store.submit(move |tx|append(tx,&NewEvent{id:format!("evt_{input}").into(),aggregate_id:session.into(),created:10,type_:"session.work.completed.1".into(),data:parse_json(&json!({"sessionID":session,"inputID":input,"assistantMessageID":"msg_work"}).to_string()).unwrap()},None).map(|_|())).unwrap().wait().unwrap();
        assert!(
            world
                .store
                .client()
                .drain_observers(std::time::Duration::from_secs(5))
        );
    };
    receipt("msg_unrelated");
    let signals =
        || serde_json::to_value(world.feedback.rows().pop().unwrap()).unwrap()["recall"].clone();
    assert_eq!(signals()["verified"], 0);
    for _ in 0..2 {
        read("alpha", "msg_prompt").await;
    }
    assert_eq!(signals()["used"], 1);
    assert_eq!(
        world.feedback.rows()[0].ranked.sessions,
        0,
        "opening a shown item does not mean an omission"
    );
    for _ in 0..2 {
        read("gamma", "msg_prompt").await;
    }
    assert_eq!(world.feedback.rows()[0].usual.needed, 1);
    assert_eq!(signals()["omitted_read"], 1);
    receipt("msg_prompt");
    assert_eq!(signals()["verified"], 1);
    assert_eq!(signals()["corrected"], 0);
    let text = "wrong ops/alpha; continue with unrelated work";
    request.messages.push(ycoding_ai::llm::Message::user(text));
    for _ in 0..2 {
        let empty = recall
            .append(
                &owner,
                &"test".into(),
                &[input.clone(), user("msg_fix", text)],
                &mut request,
                window,
                &[],
            )
            .await;
        assert!(!empty.injected);
    }
    assert_eq!(signals()["corrected"], 1);
    assert_eq!(world.feedback.rows()[0].ranked.sessions, 1);
    assert_eq!(world.feedback.rows()[0].policy, Policy::Trial);
    assert_eq!(world.calls(), 1);
}
