#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod flow;

use flow::{Root, TEXT, admit, file_store, local, registry, server, tool_reply};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    event_feed::Feed,
    harness::{Arm, Draft, Engine, Kind as Contrast, Ledger, State, Trigger, signal},
    resources::{
        agent,
        domain_state::DomainState,
        memory,
        recall::event::{Delivery, Event, Failure, Kind, NormalizedError, Reason},
    },
    session::{
        harness_events::Emitter,
        harness_reflector,
        helper_generation::{Dependencies, Generate, Generation, Request},
        run_coordinator::Coordinator,
        runner::{WallClock, harness_hooks::Hooks},
        store::Service as Sessions,
    },
    tools::{
        policy::{Authority, Publisher, helper::Role, permissions::Permissions},
        registry::{DynamicTool, Failure as ToolFailure, Options, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, parse_json, project_id::ProjectId, session, session_message::Info,
    stringify_json,
};
use ycoding_store::Store;

const DAY: i64 = 24 * 60 * 60 * 1000;
const COMPILE_ERROR: &str = "error: no such command: `tset`";

fn failed(session: &str, call: &str, text: &str) -> Event {
    Event {
        session: session::Id::new(session).unwrap(),
        agent: "build".into(),
        call: call.into(),
        tool: "shell".into(),
        kind: Kind::ToolFailure,
        paths: Vec::new(),
        failure: Some(Failure {
            text: text.into(),
            error: NormalizedError::of(text).unwrap(),
        }),
    }
}

fn draft(cue: &str, lesson: &str, error: &str) -> Draft {
    Draft {
        cue: cue.into(),
        lesson: lesson.into(),
        tool: Some("shell".into()),
        error: NormalizedError::of(error),
        path: None,
    }
}

fn ledger(root: &Path, withheld: bool) -> (Ledger, Arc<AtomicI64>) {
    let now = Arc::new(AtomicI64::new(1_000 * DAY));
    let clock = now.clone();
    (
        Ledger::new(root.join("harness"))
            .with_clock(move || clock.load(Ordering::SeqCst))
            .with_draw(move |_, _| withheld),
        now,
    )
}

fn match_once(ledger: &Ledger, session: &str, event: &Event) -> Vec<bool> {
    let offered = ledger.offer(event).unwrap();
    let deliveries: Vec<_> = offered
        .iter()
        .map(|lesson| Delivery {
            id: lesson.id.clone(),
            revision: lesson.revision.clone(),
            reason: Reason::ToolError,
            withheld: lesson.withheld,
        })
        .collect();
    assert_eq!(event.session.as_lossless().as_str(), Some(session));
    ledger.delivered(event, &deliveries).unwrap();
    offered.iter().map(|lesson| lesson.withheld).collect()
}

#[test]
fn a_candidate_is_offered_only_after_the_same_failure_is_seen_again() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    assert_eq!(ledger.status().unwrap().candidate, 1);
    let other = failed("ses_b", "call_1", "error: linker failed");
    assert!(ledger.offer(&other).unwrap().is_empty());
    let same = failed("ses_b", "call_2", COMPILE_ERROR);
    let offered = ledger.offer(&same).unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].text, "use cargo test");
    assert!(!offered[0].withheld);
    assert_eq!(ledger.status().unwrap().active, 1);
    assert_eq!(ledger.lessons().unwrap()[0].seen, 2);
}

#[test]
fn a_withheld_lesson_is_recorded_as_withheld_and_marked_not_to_be_shown() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, true);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    let event = failed("ses_b", "call_1", COMPILE_ERROR);
    assert_eq!(match_once(&ledger, "ses_b", &event), [true]);
    let status = ledger.status().unwrap();
    assert_eq!(
        (status.delivered, status.withheld),
        (
            Arm::default(),
            Arm {
                matches: 1,
                returned: 0
            }
        )
    );
    ledger
        .offer(&failed("ses_b", "call_2", COMPILE_ERROR))
        .unwrap();
    ledger
        .offer(&failed("ses_b", "call_3", COMPILE_ERROR))
        .unwrap();
    assert_eq!(
        ledger.status().unwrap().withheld,
        Arm {
            matches: 1,
            returned: 1
        }
    );
    assert!(ledger.status().unwrap().claim().starts_with("no claim"));
}

#[test]
fn a_lesson_whose_failure_keeps_coming_back_is_retired_after_ten_deliveries() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    for number in 0..10 {
        let session = format!("ses_{number}x");
        match_once(&ledger, &session, &failed(&session, "one", COMPILE_ERROR));
        ledger
            .offer(&failed(&session, "two", COMPILE_ERROR))
            .unwrap();
    }
    let status = ledger.status().unwrap();
    assert_eq!(
        status.delivered,
        Arm {
            matches: 10,
            returned: 10
        }
    );
    assert_eq!((status.active, status.retired), (0, 1));
    assert!(
        ledger
            .offer(&failed("ses_later", "one", COMPILE_ERROR))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_lesson_unused_for_thirty_days_is_retired() {
    let root = Root::new();
    let (ledger, now) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    now.fetch_add(29 * DAY, Ordering::SeqCst);
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Candidate);
    now.fetch_add(2 * DAY, Ordering::SeqCst);
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Retired);
}

#[test]
fn parallel_saves_all_persist() {
    let root = Root::new();
    let directory = root.0.join("harness");
    std::thread::scope(|scope| {
        for number in 0..6 {
            let directory = directory.clone();
            scope.spawn(move || {
                Ledger::new(directory)
                    .record(
                        "ses_a",
                        &Draft {
                            cue: format!("cue {number}"),
                            lesson: "text".into(),
                            ..Draft::default()
                        },
                    )
                    .unwrap();
            });
        }
    });
    assert_eq!(Ledger::new(directory).status().unwrap().stored(), 6);
}

fn earlier(directory: &Path, number: usize) -> (PathBuf, String) {
    let file = directory.join(format!(
        "experience/repository/repo_fixture/experiences/exp-{number:04}.md"
    ));
    let content = format!(
        "---\ntype: Experience\nx-ycoding-cue: \"cue {number}\"\nx-ycoding-lesson: \"lesson {number}\"\n---\nbody {number}\n"
    );
    (file, content)
}

#[test]
fn every_earlier_lesson_is_archived_unchanged_starts_as_a_candidate_and_restores() {
    let root = Root::new();
    let directory = root.0.join("harness");
    for number in 0..1_329 {
        let (file, content) = earlier(&directory, number);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    std::fs::write(
        directory.join("experience/repository/repo_fixture/experiences/index.md"),
        "index",
    )
    .unwrap();
    let ledger = Ledger::new(&directory);
    assert_eq!(ledger.status().unwrap().waiting, 1_329);
    assert_eq!(ledger.import().unwrap(), 1_329);
    assert_eq!(ledger.import().unwrap(), 0);
    let status = ledger.status().unwrap();
    assert_eq!(
        (
            status.candidate,
            status.active,
            status.retired,
            status.waiting
        ),
        (1_329, 0, 0, 0)
    );
    assert!(status.report(0).contains("over the 900 limit"));
    assert!(!directory.join("experience").exists());
    for number in [0, 700, 1_328] {
        let (file, content) = earlier(&directory, number);
        let archived = PathBuf::from(
            file.to_str()
                .unwrap()
                .replace("/experience/", "/experience-archive/"),
        );
        assert_eq!(std::fs::read_to_string(archived).unwrap(), content);
    }
    let (changed, _) = earlier(&directory, 7);
    std::fs::create_dir_all(changed.parent().unwrap()).unwrap();
    std::fs::write(&changed, "edited since").unwrap();
    let restored = ledger.restore().unwrap();
    assert_eq!(restored.restored, 1_328);
    assert_eq!(restored.kept, vec![changed.clone()]);
    assert_eq!(std::fs::read_to_string(&changed).unwrap(), "edited since");
    for number in (0..1_329).filter(|number| *number != 7) {
        let (file, content) = earlier(&directory, number);
        assert_eq!(std::fs::read_to_string(file).unwrap(), content);
    }
    assert_eq!(ledger.status().unwrap().stored(), 1_329);
}

#[test]
fn a_full_store_still_saves_and_archives_one_lesson_to_make_room() {
    let root = Root::new();
    let directory = root.0.join("harness");
    for number in 0..900 {
        let (file, content) = earlier(&directory, number);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let ledger = Ledger::new(&directory);
    assert_eq!(ledger.import().unwrap(), 900);
    let saved = ledger
        .record("ses_b", &draft("new", "kept", COMPILE_ERROR))
        .unwrap();
    let status = ledger.status().unwrap();
    assert_eq!((status.stored(), status.archived), (900, 1));
    assert!(
        ledger
            .lessons()
            .unwrap()
            .iter()
            .any(|lesson| lesson.id == saved)
    );
    let archived = std::fs::read_to_string(directory.join("archived.jsonl")).unwrap();
    assert_eq!(archived.lines().count(), 1, "{archived}");
}

struct Fake {
    reply: Option<&'static str>,
    requests: Mutex<Vec<String>>,
}

impl Generate for Fake {
    fn resolves(&self, _: &session::Info, _: Role, _: &ycoding_schema::agent::Info) -> bool {
        true
    }

    fn generate<'a>(&'a self, request: Request<'a>) -> Generation<'a> {
        assert_eq!(request.source, "harness-reflect");
        assert!(
            stringify_json(&ycoding_schema::DomainEncode::encode(
                &request.agent.permissions[0]
            ))
            .contains("deny")
        );
        self.requests.lock().unwrap().push(request.user.clone());
        match self.reply {
            Some(reply) => Box::pin(async move { Some(reply.to_owned()) }),
            None => Box::pin(std::future::pending()),
        }
    }
}

const LESSON: &str =
    r#"{"lesson":{"cue":"running tests","lesson":"the subcommand is cargo test"}}"#;

fn flaky() -> Arc<Registry> {
    let registry = registry();
    let tool = DynamicTool::new(
        "Run a command",
        parse_json(r#"{"type":"object","properties":{"command":{"type":"string"}}}"#).unwrap(),
        None,
        None,
        |input, _| {
            Box::pin(async move {
                if stringify_json(&input).contains("tset") {
                    return Err(ToolFailure::message(format!(
                        "{COMPILE_ERROR}\npassword=hunter2hunter2 {}",
                        "x".repeat(2_000)
                    )));
                }
                Ok(ycoding_ai::llm::ToolOutput {
                    structured: input,
                    content: Vec::new(),
                })
            })
        },
    );
    std::mem::forget(
        registry
            .register(vec![("flaky".into(), Arc::new(tool))], Options::direct())
            .unwrap(),
    );
    registry
}

struct Rig {
    sessions: Sessions,
    coordinator: Coordinator,
    ledger: PathBuf,
    fake: Arc<Fake>,
    requests: async_channel::Receiver<JsonValue>,
    server: ycoding_core::exec::TaskHandle<()>,
    _store: Store,
    _root: Root,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Rig {
    async fn new(reply: Option<&'static str>, replies: Vec<&'static str>) -> Self {
        let root = Root::new();
        let store = file_store(&root);
        let client = store.client();
        let sessions = Sessions::new(client.clone());
        let workspace = root.0.join("workspace");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();
        let memory = Arc::new(
            memory::Service::new(memory::Options {
                directory: workspace.clone(),
                home: root.0.clone(),
                data: root.0.join("data"),
                repository: None,
                limits: memory::Limits::default(),
            })
            .unwrap(),
        );
        let publisher: Publisher = Arc::new(|_| Ok(()));
        let recall = ycoding_core::session::recall::Context {
            memory: memory.clone(),
            ranking: None,
            permissions: Permissions::new(
                Authority {
                    store: client.clone(),
                    agents: Arc::new(|_| Some(("build".into(), Vec::new()))),
                },
                ProjectId::new("prj_one").unwrap(),
                publisher.clone(),
            ),
        };
        let permissions = Permissions::new(
            Authority {
                store: client.clone(),
                agents: Arc::new(|agent| {
                    Some((agent.cloned().unwrap_or_else(|| "build".into()), Vec::new()))
                }),
            },
            ProjectId::new("prj_one").unwrap(),
            publisher,
        );
        let fake = Arc::new(Fake {
            reply,
            requests: Mutex::default(),
        });
        let dependencies = Dependencies {
            store: sessions.clone(),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            generate: fake.clone(),
            memory,
            permissions,
            feed: Feed::attach(&client),
            location: ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/project"}"#).unwrap(),
            )
            .unwrap(),
        };
        let ledger = root.0.join("harness");
        let engine = Engine::new(
            Arc::new(Ledger::new(&ledger)),
            Arc::new(harness_reflector::Service::new(dependencies)),
            Arc::new(Emitter::spawn(sessions.clone(), Arc::new(WallClock))),
        );
        let (endpoint, requests, server) = server(replies).await;
        let runner = local(&store, &endpoint, flaky()).with_recall(recall);
        assert!(runner.install_harness(Hooks::new(engine)));
        Self {
            sessions,
            coordinator: Coordinator::new(Arc::new(runner)),
            ledger,
            fake,
            requests,
            server,
            _store: store,
            _root: root,
        }
    }

    async fn run(&self, name: &str, text: &str) {
        self.run_in("ses_one", name, text).await;
    }

    async fn run_in(&self, session: &str, name: &str, text: &str) {
        admit(&self.sessions, session, name, text, "steer").await;
        ycoding_core::exec::timeout(
            Duration::from_secs(10),
            self.coordinator.run(&session::Id::new(session).unwrap()),
        )
        .await
        .expect("the run did not settle")
        .unwrap();
    }

    async fn lessons(&self, count: usize) -> usize {
        for _ in 0..100 {
            let stored = Ledger::new(&self.ledger).status().unwrap().stored();
            if stored >= count {
                return stored;
            }
            ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        }
        Ledger::new(&self.ledger).status().unwrap().stored()
    }

    fn system_prompts(&self) -> Vec<String> {
        std::iter::from_fn(|| self.requests.try_recv().ok())
            .map(|body| {
                let JsonValue::Object(body) = body else {
                    panic!("request body is not an object")
                };
                let Some(JsonValue::Array(messages)) = body.get(&"messages".into()) else {
                    panic!("request has no messages")
                };
                stringify_json(&messages[0])
            })
            .collect()
    }
}

fn broken_then_fixed() -> Vec<&'static str> {
    vec![
        tool_reply("flaky", r#"{"command":"cargo tset"}"#),
        tool_reply("flaky", r#"{"command":"cargo test"}"#),
        TEXT,
    ]
}

#[compio::test]
async fn a_run_without_a_contrast_makes_no_reflection_request() {
    let rig = Rig::new(
        Some(LESSON),
        vec![tool_reply("flaky", r#"{"command":"cargo test"}"#), TEXT],
    )
    .await;
    rig.run("start", "Run the tests").await;
    ycoding_core::exec::sleep(Duration::from_millis(500)).await;
    assert!(rig.fake.requests.lock().unwrap().is_empty());
    assert_eq!(Ledger::new(&rig.ledger).status().unwrap().stored(), 0);
}

#[compio::test]
async fn a_failure_later_fixed_asks_once_with_bounded_redacted_inputs_and_keeps_the_prompt() {
    let mut replies = broken_then_fixed();
    replies.push(TEXT);
    let rig = Rig::new(Some(LESSON), replies).await;
    rig.run("start", "Run the tests").await;
    assert_eq!(rig.lessons(1).await, 1);
    let requests = rig.fake.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = parse_json(&requests[0]).unwrap();
    let JsonValue::Object(request) = request else {
        panic!("reflection request is not an object")
    };
    let field = |key: &str| match request.get(&key.into()) {
        Some(JsonValue::String(text)) => text.to_utf8().unwrap(),
        other => panic!("missing {key}: {other:?}"),
    };
    assert_eq!(field("kind"), "tool-failure-later-fixed");
    assert!(field("error").starts_with(COMPILE_ERROR));
    assert!(field("error").chars().count() <= 500);
    assert!(!requests[0].contains("hunter2"));
    assert!(field("failedInput").contains("cargo tset"));
    assert!(field("laterInput").contains("cargo test"));
    rig.run("again", "Thanks").await;
    let prompts = rig.system_prompts();
    assert_eq!(prompts.len(), 4);
    assert!(prompts.iter().all(|prompt| *prompt == prompts[0]));
}

#[compio::test]
async fn a_hung_reflector_never_delays_the_next_message() {
    let mut replies = broken_then_fixed();
    replies.push(TEXT);
    let rig = Rig::new(None, replies).await;
    rig.run("start", "Run the tests").await;
    rig.run("again", "Thanks").await;
    ycoding_core::exec::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.fake.requests.lock().unwrap().len(), 1);
}

#[compio::test]
async fn the_same_failure_in_a_later_session_reaches_the_request_unless_withheld() {
    let mut replies = broken_then_fixed();
    replies.push(tool_reply("flaky", r#"{"command":"cargo tset"}"#));
    replies.push(TEXT);
    let rig = Rig::new(Some(LESSON), replies).await;
    rig.run("start", "Run the tests").await;
    assert_eq!(rig.lessons(1).await, 1);
    rig.run_in("ses_two", "repeat", "Run the tests").await;
    let bodies = std::iter::from_fn(|| rig.requests.try_recv().ok())
        .map(|body| stringify_json(&body))
        .collect::<Vec<_>>();
    assert_eq!(bodies.len(), 5);
    let status = Ledger::new(&rig.ledger).status().unwrap();
    assert_eq!((status.delivered.matches, status.withheld.matches), {
        let shown = u64::from(bodies[4].contains("the subcommand is cargo test"));
        (shown, 1 - shown)
    });
    assert!(
        bodies[..4]
            .iter()
            .all(|body| !body.contains("the subcommand is cargo test"))
    );
}

fn shell_contrast(failed: &str, output: &str, later: &str) -> Option<Trigger> {
    let call = |id: &str, command: &str, exit: u8, output: &str| {
        serde_json::json!({
            "type": "tool",
            "id": id,
            "name": "shell",
            "time": {"created": 1},
            "state": {
                "status": "completed",
                "input": {"command": command},
                "content": [{"type": "text", "text": output}],
                "structured": {"exit": exit},
            },
        })
    };
    let message = serde_json::json!({
        "type": "assistant",
        "id": "msg_one",
        "agent": "build",
        "model": {"providerID": "test", "id": "model"},
        "time": {"created": 1},
        "content": [call("call_one", failed, 1, output), call("call_two", later, 0, "done")],
    });
    let message = Info::decode(&parse_json(&message.to_string()).unwrap()).unwrap();
    signal::detect(&session::Id::new("ses_one").unwrap(), &[message])
}

#[test]
fn a_command_fixed_by_leading_assignments_is_one_contrast() {
    for (failed, later) in [
        ("python3 t.py", "PYTHONPATH=src python3 t.py"),
        (
            "python3 t.py",
            "MODE=\"release build\" LEVEL='a b' python3 t.py",
        ),
        ("python3 t.py", "REV=$(git rev-parse HEAD) python3 t.py"),
        ("python3 t.py", "env PYTHONPATH=src python3 t.py"),
        ("python3 t.py", "env -u HOME PYTHONPATH=src python3 t.py"),
        ("python3 t.py", "export PYTHONPATH=src && python3 t.py"),
        ("python3 t.py", "PYTHONPATH=src\npython3 t.py"),
        ("cd app && make all", "cd app && MODE=release make all"),
        ("MODE=debug python3 t.py", "MODE=release python3 t.py"),
    ] {
        let trigger = shell_contrast(failed, "error: build failed", later);
        assert_eq!(
            trigger.map(|trigger| trigger.kind),
            Some(Contrast::FixedFailure),
            "{failed} then {later}"
        );
    }
}

#[test]
fn a_different_program_or_a_command_of_only_assignments_is_no_contrast() {
    for (failed, later) in [
        ("python3 t.py", "PYTHONPATH=src node t.js"),
        ("python3 t.py", "RUNNER=python3 node t.js"),
        ("python3 t.py", "PYTHONPATH=src"),
        ("FIRST=1", "SECOND=2"),
        ("export FIRST=1", "export SECOND=2"),
    ] {
        assert_eq!(
            shell_contrast(failed, "error: build failed", later),
            None,
            "{failed} then {later}"
        );
    }
}

#[test]
fn a_lesson_request_names_environment_variables_and_never_their_values() {
    let trigger = shell_contrast(
        "DEPLOY_STAGE=amber-field python3 t.py",
        "error: unknown stage amber-field",
        "env BUILD_DIR=\"/srv/inner dir\" DEPLOY_STAGE=blue-horizon python3 t.py && REGION_PIN=far-north python3 u.py",
    )
    .unwrap();
    let request = format!(
        "{}\n{}\n{}\n{}",
        trigger.error_text, trigger.failed_input, trigger.later_input, trigger.note
    );
    for value in ["amber-field", "blue-horizon", "inner dir", "far-north"] {
        assert!(!request.contains(value), "{value}: {request}");
    }
    for name in [
        "DEPLOY_STAGE=<hidden> python3 t.py",
        "BUILD_DIR=<hidden> DEPLOY_STAGE=<hidden>",
        "REGION_PIN=<hidden> python3 u.py",
    ] {
        assert!(request.contains(name), "{name}: {request}");
    }
    assert!(
        trigger.error_text.contains("unknown stage <hidden>"),
        "{}",
        trigger.error_text
    );
}
