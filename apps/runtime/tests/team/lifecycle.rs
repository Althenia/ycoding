#[path = "../child_output/mod.rs"]
mod child_output;
#[path = "../support/production_owner.rs"]
mod production_owner;

use super::support::{
    self, Client, operation, session_scope, success, text, units,
    wire::{ask, location_scope, refuse},
};
use futures_util::FutureExt;
use prost::{Message, Name};
use std::{
    collections::BTreeSet,
    env, fs,
    ops::Bound::Unbounded,
    panic::AssertUnwindSafe,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_core::{
    event_feed::Scope,
    exec,
    resources::{catalog::models_dev, config},
    session::{lifecycle, orchestration::Launch, review, step_boundary},
    ycoding_schema::{
        DomainDecode, JsonValue, parse_json, session, session_message, session_pending,
        session_review, tool_invocation,
    },
    ycoding_store::{self as store, Metadata, Options, Store, native, resources::RequestTable},
};
use ycoding_protocol::{
    connection::ProtocolError,
    domain_json::{self, Domain},
    v5::{
        self, SessionOrchestrationTask as Task, SessionOrchestrationTaskState::*,
        SessionSubagentControlAction as Action, SessionSubagentControlRequest as Control,
        session_log_item::Kind, session_log_item_value24_data_change::Kind as Change,
    },
};
use ycoding_runtime::{
    Core, Environment, LocalAuth, Production, Server, Settled,
    connector::{Credential, Enrolled, Peer},
    standard,
};

const CONTROL: &str = "session.subagent.control";
const STOP: &str = "session.subagent.cancel";
const PARENT: &str = "ses_team_parent";
const OTHER: &str = "ses_team_other";
const ROOT: &str = "YCODING_TEAM_LIFECYCLE_TEST_ROOT";
const CONFIG: &str = r#"{
    "model": {"providerID":"local","model":"bounded"},
    "providers": {"local": {
        "package":"@ycoding-ai/ai/providers/openai-compatible",
        "settings":{"baseURL":"http://127.0.0.1:0/v1"},
        "models":{"bounded":{
            "api":"chat", "limit":{"context":1024,"output":128},
            "capabilities":{"tools":true,"input":["text"],"output":["text"]}
        }}
    }},
    "compaction":{"context_safety_margin_tokens":4096}
}"#;

#[test]
fn team_control_requires_a_distinct_local_guarded_operation() {
    let dispatcher = standard().unwrap();
    assert_eq!(dispatcher.operation_id(CONTROL), Some(4137), "{CONTROL}");
    assert!(dispatcher.wired().contains(&CONTROL));
    let control = dispatcher.descriptor(4137).unwrap();
    assert_eq!(control.roles, [v5::PeerRole::LocalClient as i32]);
    assert_eq!(control.scope, v5::ScopeKind::Session as i32);
    assert_eq!(control.mutation, v5::MutationClass::Mutation as i32);
    assert_eq!(control.settlement, v5::Settlement::Completed as i32);
    assert_eq!(control.paging, v5::Paging::Unpaged as i32);
    assert_eq!(control.streaming, v5::Streaming::TypedBulk as i32);
    assert_eq!(control.sensitivity, v5::Sensitivity::Private as i32);
    assert_eq!(control.request_type, Control::full_name());
    assert_eq!(
        control.result_type,
        v5::SessionSubagentControlResult::full_name()
    );
    for name in [
        "session.subagent.cancel",
        "session.subagent.message",
        "session.subagent.resume",
    ] {
        let legacy = operation(name);
        assert_ne!(control.request_type, legacy.request_type);
        assert_ne!(control.result_type, legacy.result_type);
    }
    assert!(
        ycoding_runtime::connector::mcp::tools()
            .iter()
            .all(|tool| tool.operation != Some(CONTROL))
    );
}

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn isolated(
    name: &'static str,
    restart: bool,
    body: impl AsyncFnOnce(&mut Fixture, bool) + 'static,
) {
    if let Some(root) = env::var_os(ROOT) {
        let root = PathBuf::from(root);
        assert_eq!(env::current_dir().unwrap(), root.join("project"));
        let reopened = root.join("initial").exists();
        assert!(!reopened || restart);
        let completed = root.join(if reopened { "reopened" } else { "initial" });
        let path = root.join("store.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        let store = if reopened {
            Store::open(path, Options::core(), catalog).unwrap()
        } else {
            Store::initialize(path, Options::core(), catalog, Metadata::new([71; 16], 1)).unwrap()
        };
        production_owner::run(move |host| {
            Box::pin(async move {
                let mut f = Fixture::open(host, root, store).await;
                let result = AssertUnwindSafe(exec::timeout(
                    Duration::from_secs(60),
                    Box::pin(body(&mut f, reopened)),
                ))
                .catch_unwind()
                .await;
                drop(f.client);
                let server = f.server.shutdown().await;
                let core = f.core.shutdown().await;
                server.unwrap();
                core.unwrap();
                match result {
                    Ok(outcome) => outcome.expect("Team lifecycle did not settle"),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
                assert!(
                    f.store
                        .snapshot()
                        .unwrap()
                        .scan::<RequestTable>(Unbounded, Unbounded, 1)
                        .unwrap()
                        .is_empty(),
                    "no provider requests, including parent and helper work"
                );
            })
        });
        fs::write(completed, name).unwrap();
        return;
    }
    let path = env::temp_dir().join(format!("team-{}-{name}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let root = Directory(path.canonicalize().unwrap());
    for dir in ["home", "project", "tmp", "config", "cache", "data", "state"] {
        fs::create_dir(root.0.join(dir)).unwrap();
    }
    for phase in ["initial", "reopened"]
        .into_iter()
        .take(1 + usize::from(restart))
    {
        let mut command = Command::new(env::current_exe().unwrap());
        command.env_clear();
        for key in [
            "PATH",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
            "SystemRoot",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .current_dir(root.0.join("project"))
            .env(ROOT, &root.0)
            .env("HOME", root.0.join("home"))
            .env("CFFIXED_USER_HOME", root.0.join("home"))
            .env("TMPDIR", root.0.join("tmp"))
            .env("XDG_CONFIG_HOME", root.0.join("config"))
            .env("XDG_STATE_HOME", root.0.join("state"))
            .env("XDG_DATA_HOME", root.0.join("data"))
            .env("XDG_CACHE_HOME", root.0.join("cache"))
            .env("YCODING_DISABLE_AUTOUPDATE", "true")
            .env("YCODING_DISABLE_UPDATE_CHECK", "true")
            .env("YCODING_DISABLE_MODELS_FETCH", "true")
            .env("YCODING_CONFIG_PROJECT_DISABLE", "true")
            .args([
                "--exact",
                &format!("lifecycle::{name}"),
                "--nocapture",
                "--test-threads=1",
            ]);
        assert!(
            child_output::status(&mut command, Some(Duration::from_secs(90)))
                .unwrap()
                .success(),
            "{name} failed during {phase}"
        );
        assert_eq!(fs::read_to_string(root.0.join(phase)).unwrap(), name);
    }
}

struct Fixture {
    core: Core,
    server: Server,
    client: Client,
    directory: String,
    store: store::Client,
    boundary: Arc<step_boundary::Boundary>,
    password: String,
    controls: async_channel::Receiver<String>,
    held_until_shutdown: Vec<step_boundary::Selection>,
}

async fn connect(server: &Server, password: &str) -> Client {
    Client::open(
        server.address(),
        &[("authorization", support::basic(password))],
    )
    .await
    .unwrap()
}

fn model() -> v5::ModelRef {
    v5::ModelRef {
        provider_id: text("local"),
        id: text("bounded"),
        ..Default::default()
    }
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn child(task: &Task) -> session::Id {
    id(&units(&task.session_id))
}

fn launch_ids(parent: &str, call: &str) -> Launch {
    Launch::new(
        &id(parent),
        &tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
            message_id: session_message::Id::new("msg_team").unwrap(),
            call_id: call.into(),
        }),
        &call.into(),
    )
}

fn control(task: &Task, action: Action) -> Control {
    Control {
        params: v5::SessionSubagentControlRequestParams {
            parent_id: task.parent_id.clone(),
            child_id: task.session_id.clone(),
            expected_run: task.run.expect("a current run is required"),
            expected_revision: task.revision,
        },
        payload: v5::SessionSubagentControlRequestPayload {
            action: action as i32,
            text: None,
            message_id: None,
        },
    }
}

fn steer(task: &Task, message: &str, value: &str) -> Control {
    let mut request = control(task, Action::Steer);
    request.payload.text = Some(text(value));
    request.payload.message_id = Some(text(message));
    request
}

fn cancel(task: &Task) -> v5::SessionSubagentCancelRequest {
    v5::SessionSubagentCancelRequest {
        params: v5::SessionSubagentCancelRequestParams {
            parent_id: task.parent_id.clone(),
            child_id: task.session_id.clone(),
            expected_run: Some(task.run.unwrap()),
        },
    }
}

fn same_run(before: &Task, after: &Task) {
    assert_eq!(after.parent_id, before.parent_id);
    assert_eq!(after.session_id, before.session_id);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.description, before.description);
    assert_eq!(after.model, before.model);
    assert_eq!(after.time.created, before.time.created);
    assert_eq!(after.run, before.run);
    assert_eq!(after.run_started_at, before.run_started_at);
}

fn summary(page: &v5::SessionOrchestrationPage, expected: [u64; 6]) {
    let counts = &page.summary;
    assert_eq!(
        [
            counts.total,
            counts.active,
            counts.running,
            counts.waiting,
            counts.paused.expect("paused unreported"),
            counts.failed.expect("failed unreported")
        ],
        expected,
    );
}

#[derive(Default)]
struct History {
    admitted: Vec<String>,
    promoted: Vec<String>,
    changes: Vec<&'static str>,
    executions: usize,
    interruptions: usize,
    steps: Vec<String>,
    failed: Vec<String>,
}

impl History {
    fn check_steps(&self, count: usize) {
        assert_eq!(self.steps.len(), count);
        assert_eq!(self.steps.iter().collect::<BTreeSet<_>>().len(), count);
        assert_eq!(self.failed, self.steps);
    }
}

impl Fixture {
    async fn open(host: &production_owner::Host, root: PathBuf, store: Store) -> Self {
        let roots = config::Roots::development(&root).unwrap();
        let directory = root.join("project");
        let boundary = step_boundary::for_client(&store.client());
        let store = host.retain(store, None);
        let core = Core::production(
            &host.owner,
            store.clone(),
            Production {
                analytics: roots.data.join("analytics"),
                catalog: models_dev::Options {
                    source: "http://127.0.0.1:0/models".into(),
                    cache: roots.cache.join("models.json"),
                    file: None,
                    bundled: Some(parse_json("{}").unwrap()),
                    fetch: false,
                    user_agent: "team-lifecycle".into(),
                },
                configuration: config::LoadOptions {
                    directory: directory.clone(),
                    roots,
                    project: false,
                    file: None,
                    content: Some(CONFIG.into()),
                    env: Default::default(),
                },
                steer: None,
                ripgrep: "rg".into(),
                meeting: false,
            },
        )
        .await
        .unwrap();
        assert!(core.credentials.all().unwrap().is_empty());
        let password = ycoding_core::meeting::store::uuid().unwrap();
        let mut services = support::services(LocalAuth::with_password(&password), false);
        services.core = Some(core.clone());
        let mut dispatcher = standard().unwrap();
        let (invoked, controls) = async_channel::unbounded();
        dispatcher.observe_local_invocations(move |request| {
            if request.operation_id == 4137 {
                invoked.try_send(request.request_id.clone()).unwrap();
            }
        });
        let server = support::start(services, dispatcher).await;
        let client = connect(&server, &password).await;
        Self {
            core,
            server,
            client,
            directory: directory.to_str().unwrap().to_owned(),
            store,
            boundary,
            password,
            controls,
            held_until_shutdown: Vec::new(),
        }
    }

    async fn create(&mut self, id: &str) {
        let created: v5::SessionCreateResult = ask(
            &mut self.client,
            "session.create",
            location_scope(&self.directory),
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    id: Some(text(id)),
                    title: Some(text("Team lifecycle")),
                    model: Some(model()),
                    ..Default::default()
                },
            },
        )
        .await;
        assert_eq!(units(&created.data.id), id);
        assert!(created.data.parent_id.is_none());
    }

    async fn list(&mut self, parent: &str, limit: u64) -> v5::SessionOrchestrationPage {
        let listed: v5::SessionSubagentListResult = support::success(
            self.client
                .call(
                    "session.subagent.list",
                    session_scope(parent),
                    super::list_request(parent, Some(limit), None),
                )
                .await,
        );
        listed.data
    }

    async fn current(&mut self, task: &Task) -> Task {
        let page = self.list(&units(&task.parent_id), 10).await;
        assert!(page.cursor.next.is_none());
        let mut matches = page
            .data
            .items
            .into_iter()
            .filter(|item| item.session_id == task.session_id);
        let current = matches.next().expect("child disappeared");
        assert!(matches.next().is_none(), "duplicate child");
        current
    }

    async fn launch(&mut self, parent: &str, call: &str) -> (Task, step_boundary::Selection) {
        let ids = launch_ids(parent, call);
        let selection = self.boundary.selection(&ids.child_id);
        let (wake, started) = async_channel::bounded(1);
        let watch = self
            .core
            .events
            .subscribe_types(
                Scope::Session(ids.child_id.clone()),
                &["session.execution.started.1"],
                move || {
                    let _ = wake.try_send(());
                },
            )
            .unwrap();
        let response: v5::SessionSubagentLaunchResult = ask(
            &mut self.client,
            "session.subagent.launch",
            session_scope(parent),
            v5::SessionSubagentLaunchRequest {
                params: v5::SessionSubagentLaunchRequestParams {
                    parent_id: text(parent),
                },
                payload: v5::SessionSubagentLaunch {
                    parent_assistant_message_id: text("msg_team"),
                    tool_call_id: text(call),
                    agent: text("zeus"),
                    description: text("Inspect notes ภาษาไทย 界"),
                    prompt: text("Inspect the assignment notes."),
                    background: Some(true),
                    model: Some(model()),
                },
            },
        )
        .await;
        let task = response.data;
        assert_eq!(child(&task), ids.child_id);
        assert_eq!(units(&task.parent_id), parent);
        assert_eq!(task.model, model());
        assert_eq!(task.run, Some(1));
        assert_eq!(task.run_started_at, Some(task.time.created));
        assert_eq!(super::state(&task), SessionorchestrationTaskStateRunning);
        exec::timeout(Duration::from_secs(10), started.recv())
            .await
            .expect("child execution did not start")
            .unwrap();
        assert!(watch.next().unwrap().is_some());
        assert!(self.core.execution.is_active(&ids.child_id));
        let pending = self.core.sessions.pending(&ids.input_id).unwrap().unwrap();
        assert_eq!(&pending.session_id, ids.child_id.as_lossless());
        assert_eq!(pending.type_.as_str(), Some("user"));
        (task, selection)
    }

    async fn act(&mut self, request: Control) -> Task {
        let response: v5::SessionSubagentControlResult = ask(
            &mut self.client,
            CONTROL,
            session_scope(&units(&request.params.parent_id)),
            request,
        )
        .await;
        response.data
    }

    async fn conflict(&mut self, request: Control) {
        let _: v5::ConflictError = refuse(
            &mut self.client,
            CONTROL,
            session_scope(&units(&request.params.parent_id)),
            request,
        )
        .await;
    }

    async fn stop(&mut self, task: &Task) -> Task {
        let response: v5::SessionSubagentCancelResult = ask(
            &mut self.client,
            STOP,
            session_scope(&units(&task.parent_id)),
            cancel(task),
        )
        .await;
        same_run(task, &response.data);
        assert_eq!(
            super::state(&response.data),
            SessionorchestrationTaskStateCancelled
        );
        assert!(!self.core.execution.is_active(&child(task)));
        response.data
    }

    async fn failed(&mut self, task: &Task, steps: usize) -> Task {
        exec::timeout(
            Duration::from_secs(15),
            self.core.execution.await_idle(&child(task)),
        )
        .await
        .expect("runner did not settle");
        let failed = self.current(task).await;
        same_run(task, &failed);
        assert_eq!(super::state(&failed), SessionorchestrationTaskStateFailed);
        assert!(failed.time.updated >= task.run_started_at.unwrap());
        self.history(&failed).await.check_steps(steps);
        failed
    }

    async fn history(&mut self, task: &Task) -> History {
        let response: v5::SessionLogReadResult = ask(
            &mut self.client,
            "session.log.read",
            session_scope(&units(&task.session_id)),
            v5::SessionLogReadRequest {
                params: v5::SessionLogReadRequestParams {
                    session_id: task.session_id.clone(),
                },
                query: Default::default(),
            },
        )
        .await;
        assert!(response.data.next.is_none(), "verify the entire child log");
        let mut history = History::default();
        for item in response.data.items {
            match item.kind.unwrap() {
                Kind::Value14(event) => history.promoted.push(units(&event.data.input_id)),
                Kind::Value15(event) => history.admitted.push(units(&event.data.input_id)),
                Kind::Value17(_) => history.executions += 1,
                Kind::Value20(_) => history.interruptions += 1,
                Kind::Value24(event) => {
                    assert_eq!(event.durable.aggregate_id, task.session_id);
                    let (name, version) = match event.data.change.kind.unwrap() {
                        Change::Value1(_) => ("launched", 1),
                        Change::Value2(_) => ("started", 1),
                        Change::Value4(_) => ("progressed", 1),
                        Change::Value5(_) => ("question", 1),
                        Change::Value7(_) => ("cancelling", 1),
                        Change::Value8(_) => ("cancelled", 1),
                        Change::Value10(_) => ("failed", 1),
                        Change::Value11(_) => ("lost", 1),
                        Change::Value15(_) => ("paused", 2),
                        Change::Value16(_) => ("unpaused", 2),
                        other => panic!("unexpected task change: {other:?}"),
                    };
                    assert_eq!(event.durable.version, version, "{name}");
                    history.changes.push(name);
                }
                Kind::Value30(event) => {
                    assert_eq!(event.data.model, model());
                    history.steps.push(units(&event.data.assistant_message_id));
                }
                Kind::Value31(_) => panic!("an over-budget Step cannot succeed"),
                Kind::Value32(event) => {
                    assert_eq!(units(&event.data.error.r#type), "context.limit");
                    history.failed.push(units(&event.data.assistant_message_id));
                }
                _ => {}
            }
        }
        history
    }
}

#[test]
fn healthy_empty_summary_reports_zero_paused_and_failed() {
    isolated(
        "healthy_empty_summary_reports_zero_paused_and_failed",
        false,
        async |f, _| {
            f.create(PARENT).await;
            let page = f.list(PARENT, 1).await;
            assert!(page.data.items.is_empty());
            assert_eq!(
                (
                    page.summary.total,
                    page.summary.active,
                    page.summary.running,
                    page.summary.waiting
                ),
                (0, 0, 0, 0)
            );
            let Domain::Object(fields) = domain_json::decode(
                &v5::SessionOrchestrationSummary::full_name(),
                &page.summary.encode_to_vec(),
            )
            .unwrap() else {
                panic!("invalid subagent summary")
            };
            let count = |key: &str| {
                fields
                    .iter()
                    .find(|(name, _)| name.iter().copied().eq(key.encode_utf16()))
                    .map(|(_, value)| value.clone())
            };
            assert_eq!(
                [count("paused"), count("failed")],
                [Some(Domain::Number(0.0)), Some(Domain::Number(0.0))],
                "an empty list must distinguish zero paused and failed from unreported counts"
            );
        },
    );
}

#[test]
fn pause_acknowledges_the_boundary_and_resume_runs_the_saved_input_once() {
    isolated(
        "pause_acknowledges_the_boundary_and_resume_runs_the_saved_input_once",
        false,
        async |f, _| {
            f.create(PARENT).await;
            let (running, gate) = f.launch(PARENT, "call_park").await;
            let target = child(&running);
            let initial = f.core.sessions.pending_list(&target).unwrap();
            assert_eq!(initial.len(), 1);
            let step = f.boundary.boundary_guard(&target).await;
            let pause = control(&running, Action::Pause);
            let sent = f
                .client
                .send(CONTROL, session_scope(PARENT), pause.encode_to_vec())
                .await;
            assert_eq!(f.controls.recv().await.unwrap(), sent);
            assert!(
                exec::timeout(Duration::from_millis(250), f.client.settle(&sent))
                    .await
                    .is_err(),
                "Pause was acknowledged while the boundary was still held"
            );
            assert_eq!(
                super::state(&f.current(&running).await),
                SessionorchestrationTaskStateRunning
            );
            let generation = f
                .core
                .execution
                .coordinator()
                .interruptible_generation(&target)
                .unwrap();
            drop(step);
            let reply: v5::SessionSubagentControlResult = success(f.client.settle(&sent).await);
            let paused = reply.data;
            same_run(&running, &paused);
            assert_eq!(paused.revision, running.revision + 1);
            assert_eq!(super::state(&paused), SessionorchestrationTaskStatePaused);
            drop(gate);
            f.core.execution.wake(&target).unwrap();
            f.conflict(pause).await;
            f.conflict(control(&paused, Action::Pause)).await;
            f.conflict(steer(&paused, "msg_not_running", "Not while paused"))
                .await;
            f.conflict(control(&paused, Action::Retry)).await;
            let legacy = f
                .client
                .call(
                    "session.subagent.resume",
                    session_scope(PARENT),
                    super::resume_request(PARENT, &units(&paused.session_id)),
                )
                .await;
            assert_eq!(
                support::rejected(legacy).type_name,
                v5::ConflictError::full_name()
            );
            let page = f.list(PARENT, 1).await;
            summary(&page, [1, 1, 0, 0, 1, 0]);
            let shown = &page.data.items[0];
            same_run(&paused, shown);
            let preview = shown.retirement.as_ref().unwrap();
            assert!(!preview.eligible);
            assert_eq!(
                preview.reason.as_ref().map(units).as_deref(),
                Some("active")
            );
            let refused: v5::SessionSubagentRemoveFinishedResult = ask(
                &mut f.client,
                "session.subagent.removeFinished",
                session_scope(PARENT),
                v5::SessionSubagentRemoveFinishedRequest {
                    params: v5::SessionSubagentRemoveFinishedRequestParams {
                        session_id: text(PARENT),
                        command_id: text("never-paused"),
                    },
                    payload: v5::SessionSubagentRemoveFinishedRequestPayload {
                        receipt_only: false,
                        targets: vec![v5::SessionSubagentRemovalTarget {
                            child_id: shown.session_id.clone(),
                            revision: shown.revision,
                            run: shown.run.unwrap(),
                        }],
                    },
                },
            )
            .await;
            let [outcome] = refused.data.results.as_slice() else {
                panic!("missing removal refusal")
            };
            assert_eq!(
                outcome.status,
                v5::SessionSubagentRemovalStatus::Refused as i32
            );
            assert_eq!(outcome.reason, Some(text("active")));
            assert_eq!(f.core.sessions.pending_list(&target).unwrap(), initial);
            assert_eq!(
                f.core
                    .execution
                    .coordinator()
                    .interruptible_generation(&target),
                Some(generation)
            );
            let held = f.history(&paused).await;
            held.check_steps(0);
            assert_eq!(held.changes, ["launched", "started", "paused"]);
            assert_eq!((held.executions, held.interruptions), (1, 0));
            assert!(held.promoted.is_empty());

            let resume = control(&paused, Action::Resume);
            let resumed = f.act(resume.clone()).await;
            same_run(&paused, &resumed);
            assert_eq!(super::state(&resumed), SessionorchestrationTaskStateRunning);
            assert_eq!(resumed.revision, paused.revision + 1);
            let failed = f.failed(&resumed, 1).await;
            f.conflict(resume).await;
            let history = f.history(&failed).await;
            assert_eq!(
                history.changes,
                ["launched", "started", "paused", "unpaused", "failed"]
            );
            assert_eq!(history.admitted, [initial[0].id.to_utf8().unwrap()]);
            assert_eq!(history.promoted, history.admitted);
            assert_eq!((history.executions, history.interruptions), (1, 0));
            assert!(f.core.sessions.pending_list(&target).unwrap().is_empty());
            summary(&f.list(PARENT, 1).await, [1, 0, 0, 0, 0, 1]);
        },
    );
}

#[test]
fn stale_identity_and_invalid_steers_never_change_or_wake_another_task() {
    isolated(
        "stale_identity_and_invalid_steers_never_change_or_wake_another_task",
        false,
        async |f, _| {
            f.create(PARENT).await;
            f.create(OTHER).await;
            let (running, gate) = f.launch(PARENT, "call_target").await;
            let (other, other_gate) = f.launch(OTHER, "call_unrelated").await;
            let target = child(&running);
            let pending = f.core.sessions.pending_list(&target).unwrap();
            let sibling = f.core.sessions.pending_list(&child(&other)).unwrap();
            let original = f.current(&running).await;
            let control_scope = || session_scope(PARENT);
            let pause = control(&original, Action::Pause);
            let _: v5::InvalidRequestError =
                refuse(&mut f.client, CONTROL, session_scope(OTHER), pause.clone()).await;
            let mut wrong = pause.clone();
            wrong.params.child_id = other.session_id.clone();
            let _: v5::ForbiddenError =
                refuse(&mut f.client, CONTROL, control_scope(), wrong).await;
            let mut missing = pause.clone();
            missing.params.child_id = text("ses_missing");
            let _: v5::SessionNotFoundError =
                refuse(&mut f.client, CONTROL, control_scope(), missing).await;
            let mut bad_run = pause.clone();
            bad_run.params.expected_run += 1;
            f.conflict(bad_run).await;
            f.conflict(control(&original, Action::Resume)).await;
            f.conflict(control(&original, Action::Retry)).await;

            let mut zero = pause.clone();
            zero.params.expected_run = 0;
            let mut too_large = pause.clone();
            too_large.params.expected_revision = 9_007_199_254_740_992;
            let mut oversized_run = pause.clone();
            oversized_run.params.expected_run = 9_007_199_254_740_992;
            for invalid in [
                zero,
                too_large,
                oversized_run,
                steer(&original, "msg_bad", ""),
            ] {
                let encoded = invalid.encode_to_vec();
                assert!(encoded.len() as u64 <= ycoding_protocol::limits::INLINE_BODY_BYTES);
                assert!(
                    ycoding_protocol::validate_binary(&Control::full_name(), &encoded).is_err()
                );
                assert_eq!(
                    f.client
                        .call_result(CONTROL, control_scope(), encoded)
                        .await,
                    Err(ProtocolError::Malformed)
                );
            }
            let limit = "🧭".repeat(32_768);
            let boundary = steer(&original, "msg_bad", &limit).encode_to_vec();
            ycoding_protocol::validate_binary(&Control::full_name(), &boundary).unwrap();
            let oversized = steer(&original, "msg_bad", &format!("{limit}a")).encode_to_vec();
            assert_eq!(
                ycoding_protocol::validate_binary(&Control::full_name(), &oversized),
                Err(ycoding_protocol::WireError("text constraint"))
            );
            for encoded in [boundary, oversized] {
                assert!(encoded.len() as u64 > ycoding_protocol::limits::INLINE_BODY_BYTES);
                assert_eq!(
                    f.client
                        .call_result(CONTROL, control_scope(), encoded)
                        .await,
                    Err(ProtocolError::Limit)
                );
            }
            let mut bare_message = control(&original, Action::Steer);
            bare_message.payload.message_id = Some(text("msg_bad"));
            let mut bare_text = control(&original, Action::Steer);
            bare_text.payload.text = Some(text("no message ID"));
            for invalid in [
                control(&original, Action::Steer),
                bare_message,
                bare_text,
                steer(&original, "msg_bad", " \t\n "),
                steer(&original, "not-a-message", "hello"),
            ] {
                let _: v5::InvalidRequestError =
                    refuse(&mut f.client, CONTROL, control_scope(), invalid).await;
            }
            for action in [Action::Pause, Action::Resume, Action::Retry] {
                let mut extra = steer(&original, "msg_bad", "not valid for a lifecycle change");
                extra.payload.action = action as i32;
                let _: v5::InvalidRequestError =
                    refuse(&mut f.client, CONTROL, control_scope(), extra).await;
            }
            assert_eq!(f.current(&running).await, original);
            assert_eq!(f.core.sessions.pending_list(&target).unwrap(), pending);
            f.core
                .orchestration
                .progress(&target, "Checked the first page")
                .await
                .unwrap();
            let advanced = f.current(&running).await;
            assert_eq!(advanced.revision, original.revision + 1);
            same_run(&original, &advanced);
            f.conflict(pause).await;
            f.conflict(steer(&original, "msg_stale", "late instruction"))
                .await;
            assert_eq!(f.core.sessions.pending_list(&target).unwrap(), pending);

            let request = steer(&advanced, "msg_verified", "Use the second page ภาษาไทย 界");
            let receipt = f.act(request.clone()).await;
            same_run(&advanced, &receipt);
            assert_eq!(receipt.revision, advanced.revision);
            assert_eq!(super::state(&receipt), SessionorchestrationTaskStateRunning);
            f.client = connect(&f.server, &f.password).await;
            assert_eq!(f.act(request).await, receipt);
            f.conflict(steer(&advanced, "msg_verified", "different message"))
                .await;
            f.conflict(steer(
                &other,
                "msg_verified",
                "Use the second page ภาษาไทย 界",
            ))
            .await;
            let inputs = f.core.sessions.pending_list(&target).unwrap();
            assert_eq!(inputs.len(), 2);
            assert_eq!(inputs[0], pending[0]);
            assert_eq!(inputs[1].id.as_str(), Some("msg_verified"));
            assert_eq!(inputs[1].type_.as_str(), Some("synthetic"));
            assert_eq!(
                inputs[1].delivery.as_ref().and_then(|value| value.as_str()),
                Some("steer")
            );
            let data = session_pending::SyntheticData::decode(&inputs[1].data).unwrap();
            let body = data
                .text
                .as_str()
                .unwrap()
                .strip_prefix("Parent message:\n")
                .unwrap();
            let JsonValue::Object(body) = parse_json(body).unwrap() else {
                panic!("missing parent message")
            };
            assert_eq!(
                body.get(&"text".into()),
                Some(&JsonValue::String("Use the second page ภาษาไทย 界".into()))
            );
            let metadata = data.metadata.unwrap();
            assert_eq!(
                metadata.get(&"childID".into()),
                Some(&JsonValue::String(target.as_lossless().clone()))
            );
            assert_eq!(
                metadata.get(&"parentID".into()),
                Some(&JsonValue::String(PARENT.into()))
            );
            let history = f.history(&advanced).await;
            assert_eq!(
                history.admitted,
                [pending[0].id.to_utf8().unwrap(), "msg_verified".to_string()]
            );
            assert!(history.promoted.is_empty());
            assert_eq!(history.executions, 1);
            history.check_steps(0);
            assert_eq!(
                f.core.sessions.pending_list(&child(&other)).unwrap(),
                sibling
            );
            assert!(f.core.execution.is_active(&child(&other)));
            assert_eq!(f.current(&other).await.revision, other.revision);
            let stopped = f.stop(&advanced).await;
            f.conflict(steer(&stopped, "msg_closed", "do not restart"))
                .await;
            f.conflict(control(&stopped, Action::Retry)).await;
            assert_eq!(f.core.sessions.pending_list(&target).unwrap(), inputs);
            f.stop(&other).await;
            drop((gate, other_gate));
        },
    );
}

#[test]
fn paged_counts_track_only_this_parent_and_stop_cancels_a_paused_run() {
    isolated(
        "paged_counts_track_only_this_parent_and_stop_cancels_a_paused_run",
        false,
        async |f, _| {
            f.create(PARENT).await;
            f.create(OTHER).await;
            let root = id(PARENT);
            f.held_until_shutdown.push(f.boundary.selection(&root));
            let prompt: v5::SessionPromptResult = ask(
                &mut f.client,
                "session.prompt",
                session_scope(PARENT),
                v5::SessionPromptRequest {
                    params: v5::SessionPromptRequestParams {
                        session_id: text(PARENT),
                    },
                    payload: v5::SessionPromptRequestPayload {
                        id: Some(text("msg_root_work")),
                        text: text("Keep reading the notes."),
                        resume: Some(true),
                        ..Default::default()
                    },
                },
            )
            .await;
            assert_eq!(units(&prompt.data.id), "msg_root_work");
            let root_generation = f
                .core
                .execution
                .coordinator()
                .interruptible_generation(&root)
                .unwrap();
            let (other, other_gate) = f.launch(OTHER, "call_shared").await;
            let (first, first_gate) = f.launch(PARENT, "call_shared").await;
            let (second, second_gate) = f.launch(PARENT, "call_second").await;
            let (third, third_gate) = f.launch(PARENT, "call_third").await;
            let (waiting, waiting_gate) = f.launch(PARENT, "call_answer").await;
            let question = f
                .core
                .orchestration
                .question(&child(&waiting), "Which page?", None)
                .await
                .unwrap();
            assert!(!question.auto_answered);
            let waiting = f.current(&waiting).await;
            assert_eq!(super::state(&waiting), SessionorchestrationTaskStateWaiting);
            let (to_pause, pause_gate) = f.launch(PARENT, "call_hold").await;
            let paused = f.act(control(&to_pause, Action::Pause)).await;
            drop(pause_gate);
            let (to_fail, fail_gate) = f.launch(PARENT, "call_fail").await;
            drop(fail_gate);
            let failed = f.failed(&to_fail, 1).await;
            let tasks = [&first, &second, &third, &waiting, &paused, &failed];
            let expected = tasks
                .map(|task| units(&task.session_id))
                .into_iter()
                .collect::<BTreeSet<_>>();
            assert_eq!(expected.len(), 6);
            assert!(!expected.contains(&units(&other.session_id)));
            let mut seen = BTreeSet::new();
            let mut cursor: Option<String> = None;
            for n in 0..6 {
                let result: v5::SessionSubagentListResult = success(
                    f.client
                        .call(
                            "session.subagent.list",
                            session_scope(PARENT),
                            super::list_request(PARENT, Some(1), cursor.as_deref()),
                        )
                        .await,
                );
                let page = result.data;
                summary(&page, [6, 5, 3, 1, 1, 1]);
                assert_eq!(page.data.items.len(), 1);
                let row = &page.data.items[0];
                assert!(seen.insert(units(&row.session_id)));
                let original = tasks
                    .iter()
                    .find(|task| task.session_id == row.session_id)
                    .unwrap();
                same_run(original, row);
                assert_eq!(
                    (row.state, row.revision),
                    (original.state, original.revision)
                );
                cursor = page.cursor.next.as_ref().map(units);
                assert_eq!(cursor.is_some(), n < 5);
            }
            assert_eq!(seen, expected);
            summary(&f.list(OTHER, 1).await, [1, 1, 1, 0, 0, 0]);
            for action in [Action::Pause, Action::Resume, Action::Retry] {
                f.conflict(control(&waiting, action)).await;
            }
            f.conflict(steer(&waiting, "msg_wait", "not an answer"))
                .await;
            assert_eq!(f.current(&waiting).await, waiting);
            let stopped = f.stop(&paused).await;
            assert_eq!(stopped.revision, paused.revision + 2);
            f.conflict(control(&paused, Action::Resume)).await;
            let history = f.history(&stopped).await;
            history.check_steps(0);
            assert_eq!(
                history.changes,
                ["launched", "started", "paused", "cancelling", "cancelled"]
            );
            assert_eq!(history.interruptions, 1);
            summary(&f.list(PARENT, 1).await, [6, 4, 3, 1, 0, 1]);
            assert_eq!(
                f.core
                    .execution
                    .coordinator()
                    .interruptible_generation(&root),
                Some(root_generation)
            );
            assert!(
                f.core
                    .sessions
                    .pending(&session_message::Id::new("msg_root_work").unwrap())
                    .unwrap()
                    .is_some()
            );
            for task in [&first, &second, &third, &other] {
                assert!(f.core.execution.is_active(&child(task)));
                let current = f.current(task).await;
                assert_eq!(super::state(&current), SessionorchestrationTaskStateRunning);
                assert_eq!(current.revision, task.revision);
            }
            for task in [&first, &second, &third, &waiting] {
                f.stop(task).await;
            }
            summary(&f.list(PARENT, 1).await, [6, 0, 0, 0, 0, 1]);
            summary(&f.list(OTHER, 1).await, [1, 1, 1, 0, 0, 0]);
            f.stop(&other).await;
            drop((
                other_gate,
                first_gate,
                second_gate,
                third_gate,
                waiting_gate,
            ));
        },
    );
}

#[test]
fn a_late_pause_and_steer_cannot_undo_a_stop() {
    isolated(
        "a_late_pause_and_steer_cannot_undo_a_stop",
        false,
        async |f, _| {
            f.create(PARENT).await;
            let (running, gate) = f.launch(PARENT, "call_terminal").await;
            let target = child(&running);
            let held = f.boundary.boundary_guard(&target).await;
            let pause = f
                .client
                .send(
                    CONTROL,
                    session_scope(PARENT),
                    control(&running, Action::Pause).encode_to_vec(),
                )
                .await;
            assert_eq!(f.controls.recv().await.unwrap(), pause);
            let stopped = exec::timeout(Duration::from_secs(5), f.stop(&running))
                .await
                .expect("a pending Pause must not serialize Stop behind the held Step boundary");
            drop((held, gate));
            assert_eq!(
                support::rejected(f.client.settle(&pause).await).type_name,
                v5::ConflictError::full_name()
            );
            f.conflict(steer(
                &running,
                "msg_arrived_late",
                "must not revive the child",
            ))
            .await;
            f.conflict(control(&running, Action::Pause)).await;
            let current = f.current(&running).await;
            same_run(&stopped, &current);
            assert_eq!(
                super::state(&current),
                SessionorchestrationTaskStateCancelled
            );
            assert_eq!(current.revision, stopped.revision);
            let history = f.history(&current).await;
            assert_eq!(
                history.changes,
                ["launched", "started", "cancelling", "cancelled"]
            );
            assert_eq!(history.admitted.len(), 1);
            assert_eq!(history.interruptions, 1);
            history.check_steps(0);
            assert!(!f.core.execution.is_active(&target));
            summary(&f.list(PARENT, 1).await, [1, 0, 0, 0, 0, 0]);
        },
    );
}

#[test]
fn failed_and_cancelled_retries_each_create_one_new_run_and_no_duplicate_worker() {
    isolated(
        "failed_and_cancelled_retries_each_create_one_new_run_and_no_duplicate_worker",
        false,
        async |f, _| {
            f.create(PARENT).await;
            for (call, cancelled) in [("call_cancelled", true), ("call_failed", false)] {
                let (running, gate) = f.launch(PARENT, call).await;
                let target = child(&running);
                let first_input = launch_ids(PARENT, call)
                    .input_id
                    .as_lossless()
                    .to_utf8()
                    .unwrap();
                let terminal = if cancelled {
                    let paused = f.act(control(&running, Action::Pause)).await;
                    let stopped = f.stop(&paused).await;
                    drop(gate);
                    stopped
                } else {
                    drop(gate);
                    f.failed(&running, 1).await
                };
                let initial_steps = usize::from(!cancelled);
                let gate = f.boundary.selection(&target);
                let before = f.history(&terminal).await;
                before.check_steps(initial_steps);
                assert_eq!(before.admitted, std::slice::from_ref(&first_input));
                let retry = control(&terminal, Action::Retry);
                let mut second_client = connect(&f.server, &f.password).await;
                let encoded = retry.encode_to_vec();
                let (left, right) = futures_util::join!(
                    f.client
                        .call(CONTROL, session_scope(PARENT), encoded.clone()),
                    second_client.call(CONTROL, session_scope(PARENT), encoded),
                );
                let (accepted, rejected) =
                    if matches!(&left, ycoding_protocol::connection::Outcome::Rejected(_)) {
                        (right, left)
                    } else {
                        (left, right)
                    };
                assert_eq!(
                    support::rejected(rejected).type_name,
                    v5::ConflictError::full_name()
                );
                let reply: v5::SessionSubagentControlResult = success(accepted);
                let next = reply.data;
                assert_eq!(next.session_id, terminal.session_id);
                assert_eq!(next.parent_id, terminal.parent_id);
                assert_eq!(next.run, Some(2));
                assert_eq!(next.revision, terminal.revision + 1);
                assert_eq!(super::state(&next), SessionorchestrationTaskStateRunning);
                assert_eq!(next.time.created, running.time.created);
                assert_eq!(next.run_started_at, Some(next.time.updated));
                assert!(next.time.updated >= terminal.time.updated);
                same_run(&next, &f.current(&next).await);
                f.conflict(retry).await;
                let _: v5::ConflictError = refuse(
                    &mut f.client,
                    STOP,
                    session_scope(PARENT),
                    cancel(&terminal),
                )
                .await;
                let mut stale = control(&next, Action::Pause);
                stale.params.expected_run = 1;
                f.conflict(stale).await;
                let inputs = f.core.sessions.pending_list(&target).unwrap();
                assert_eq!(inputs.len(), 1);
                let next_input = inputs[0].id.to_utf8().unwrap();
                if cancelled {
                    assert_eq!(
                        next_input, first_input,
                        "use the original unconsumed assignment"
                    );
                    assert_eq!(inputs[0].type_.as_str(), Some("user"));
                } else {
                    assert_ne!(
                        next_input, first_input,
                        "consumed input must not be replayed"
                    );
                    assert_eq!(inputs[0].type_.as_str(), Some("synthetic"));
                    let data = session_pending::SyntheticData::decode(&inputs[0].data).unwrap();
                    assert!(!data.text.is_empty());
                    assert!(data.text.len() <= 65_536);
                }
                drop(gate);
                let failed = f.failed(&next, initial_steps + 1).await;
                let history = f.history(&failed).await;
                assert_eq!(history.executions, 2);
                assert_eq!(
                    history
                        .changes
                        .iter()
                        .filter(|change| **change == "started")
                        .count(),
                    2
                );
                assert_eq!(history.admitted.len(), initial_steps + 1);
                assert_eq!(history.promoted, history.admitted);
                assert_eq!(history.admitted.last(), Some(&next_input));
                assert_eq!(failed.run_started_at, next.run_started_at);
                assert!(f.core.sessions.pending_list(&target).unwrap().is_empty());
            }
            summary(&f.list(PARENT, 1).await, [2, 0, 0, 0, 0, 2]);
        },
    );
}

#[test]
fn paused_work_survives_process_reopen_and_lost_work_is_not_a_retry() {
    isolated(
        "paused_work_survives_process_reopen_and_lost_work_is_not_a_retry",
        true,
        async |f, reopened| {
            let saved = PathBuf::from(&f.directory)
                .parent()
                .unwrap()
                .join("pause.pb");
            let ids = launch_ids(PARENT, "call_reopen");
            let unpaused = launch_ids(PARENT, "call_unfinished");
            if !reopened {
                f.create(PARENT).await;
                let (running, gate) = f.launch(PARENT, "call_reopen").await;
                let paused = f.act(control(&running, Action::Pause)).await;
                assert_eq!(super::state(&paused), SessionorchestrationTaskStatePaused);
                drop(gate);
                let (_, busy) = f.launch(PARENT, "call_unfinished").await;
                f.held_until_shutdown.push(busy);
                let displayed = f.current(&paused).await;
                same_run(&paused, &displayed);
                fs::write(&saved, displayed.encode_to_vec()).unwrap();
                summary(&f.list(PARENT, 1).await, [2, 2, 1, 0, 1, 0]);
                return;
            }
            let paused = Task::decode(fs::read(saved).unwrap().as_slice()).unwrap();
            assert_eq!(child(&paused), ids.child_id);
            assert_eq!(f.current(&paused).await, paused);
            let page = f.list(PARENT, 10).await;
            summary(&page, [2, 1, 0, 0, 1, 0]);
            let lost = page
                .data
                .items
                .iter()
                .find(|row| child(row) == unpaused.child_id)
                .unwrap();
            assert_eq!(super::state(lost), SessionorchestrationTaskStateLost);
            assert_eq!(lost.run, Some(1));
            assert_eq!(f.core.orchestration.recover_restart().await.unwrap(), 0);
            assert_eq!(f.core.orchestration.reconcile_stale().await.unwrap(), 0);
            f.core.execution.wake(&ids.child_id).unwrap();
            assert!(!f.core.execution.is_active(&ids.child_id));
            assert_eq!(f.current(&paused).await, paused);
            let pending = f.core.sessions.pending(&ids.input_id).unwrap().unwrap();
            assert_eq!(pending.session_id, *ids.child_id.as_lossless());
            let held = f.history(&paused).await;
            held.check_steps(0);
            assert_eq!(held.changes, ["launched", "started", "paused"]);
            assert!(held.promoted.is_empty());
            assert_eq!((held.executions, held.interruptions), (1, 1));
            for action in [Action::Pause, Action::Resume, Action::Retry] {
                f.conflict(control(lost, action)).await;
            }
            f.conflict(steer(lost, "msg_no_restart", "Not a recovery decision"))
                .await;
            assert!(!f.core.execution.is_active(&unpaused.child_id));
            assert_eq!(f.current(lost).await, *lost);
            let resumed = f.act(control(&paused, Action::Resume)).await;
            same_run(&paused, &resumed);
            assert_eq!(resumed.revision, paused.revision + 1);
            let failed = f.failed(&resumed, 1).await;
            let history = f.history(&failed).await;
            assert_eq!(
                history.changes,
                ["launched", "started", "paused", "unpaused", "failed"]
            );
            assert_eq!(history.admitted, [pending.id.to_utf8().unwrap()]);
            assert_eq!(history.promoted, history.admitted);
            assert_eq!(history.executions, 2);
            summary(&f.list(PARENT, 1).await, [2, 0, 0, 0, 0, 1]);
            assert_eq!(f.current(lost).await, *lost);
        },
    );
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn archive_and_open_review_are_checked_at_commit_not_just_when_listed() {
    isolated(
        "archive_and_open_review_are_checked_at_commit_not_just_when_listed",
        false,
        async |f, _| {
            f.create(PARENT).await;
            let (running, gate) = f.launch(PARENT, "call_held").await;
            let target = child(&running);
            let original = f.core.sessions.pending_list(&target).unwrap();
            let request = control(&running, Action::Pause);
            let step = f.boundary.boundary_guard(&target).await;
            let sent = f
                .client
                .send(CONTROL, session_scope(PARENT), request.encode_to_vec())
                .await;
            assert_eq!(f.controls.recv().await.unwrap(), sent);
            assert!(
                f.core
                    .sessions
                    .change(&target, lifecycle::Change::Archive)
                    .await
                    .unwrap()
            );
            drop(step);
            assert_eq!(
                support::rejected(f.client.settle(&sent).await).type_name,
                v5::ConflictError::full_name()
            );
            f.conflict(steer(&running, "msg_archived", "must remain closed"))
                .await;
            assert!(
                f.core
                    .sessions
                    .change(&target, lifecycle::Change::Unarchive)
                    .await
                    .unwrap()
            );
            let paused = f.act(request).await;
            assert!(
                f.core
                    .sessions
                    .change(&id(PARENT), lifecycle::Change::Archive)
                    .await
                    .unwrap()
            );
            f.conflict(control(&paused, Action::Resume)).await;
            assert!(
                f.core
                    .sessions
                    .change(&id(PARENT), lifecycle::Change::Unarchive)
                    .await
                    .unwrap()
            );
            let review = f.core.reviews.open(review::OpenInput {
            session_id: target.clone(),
            kind: session_review::Kind::Question,
            reason: session_review::Reason::FreeText,
            choice: None, confidence: None, grades: None,
            origin: session_review::Origin::Request {request_id: "frm_team".into(), executor: false},
            payload: session_review::Payload::decode(&parse_json(
                r#"{"type":"form","title":"Which page?","fields":[{"key":"page","type":"string","required":true}]}"#,
            ).unwrap()).unwrap(),
            limit: 16, conversion: false, created: now(),
        }).await.unwrap();
            f.conflict(control(&paused, Action::Resume)).await;
            assert_eq!(f.core.sessions.pending_list(&target).unwrap(), original);
            assert_eq!(f.core.reviews.list(&id(PARENT)).unwrap(), [review]);
            let after = f.current(&paused).await;
            assert_eq!(super::state(&after), SessionorchestrationTaskStatePaused);
            same_run(&paused, &after);
            assert_eq!(after.revision, paused.revision);
            let history = f.history(&after).await;
            assert_eq!(history.changes, ["launched", "started", "paused"]);
            history.check_steps(0);
            drop(gate);
        },
    );
}

#[test]
fn an_older_local_peer_or_remote_peer_cannot_control_a_current_child() {
    isolated(
        "an_older_local_peer_or_remote_peer_cannot_control_a_current_child",
        false,
        async |f, _| {
            f.create(PARENT).await;
            let (running, gate) = f.launch(PARENT, "call_local_only").await;
            let mut services = support::services(LocalAuth::with_password(&f.password), false);
            services.core = Some(f.core.clone());
            let environment = Arc::new(Environment {
                services,
                urls: vec![],
                subscriptions: Default::default(),
                uploads: Default::default(),
            });
            let dispatcher = standard().unwrap();
            assert!(dispatcher.greeted("old", &[0; 32]));
            let request = v5::Request {
                request_id: "wire-4137".into(),
                operation_id: 4137,
                scope: session_scope(PARENT),
                payload: control(&running, Action::Pause).encode_to_vec(),
            };
            let peer = Peer::authenticate(
                &Enrolled::new("https://relay.invalid", "team-device".into()).unwrap(),
                &Credential::new(
                    "test-only".into(),
                    now() + 60_000,
                    "https://relay.invalid".into(),
                    "team-device".into(),
                ),
                now(),
            )
            .unwrap();
            assert!(
                dispatcher
                    .invoke_remote(environment.clone(), "remote".into(), &peer, request.clone())
                    .await
                    .is_none()
            );
            let Some(Settled::Result(reply)) =
                dispatcher.invoke(environment, "old".into(), request).await
            else {
                panic!("older client was not refused")
            };
            let Some(v5::result::Outcome::Error(error)) = reply.outcome else {
                panic!("older client controlled the task")
            };
            assert_eq!(error.type_name, v5::ForbiddenError::full_name());
            let current = f.current(&running).await;
            same_run(&running, &current);
            assert_eq!(current.revision, running.revision);
            assert_eq!(super::state(&current), SessionorchestrationTaskStateRunning);
            assert_eq!(f.history(&current).await.changes, ["launched", "started"]);
            let paused = f.act(control(&current, Action::Pause)).await;
            assert_eq!(super::state(&paused), SessionorchestrationTaskStatePaused);
            f.stop(&paused).await;
            drop(gate);
        },
    );
}
