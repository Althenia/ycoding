#[path = "../child_output/mod.rs"]
mod child_output;

use super::support::{
    self, Client, record, session_scope, start, success, text, units,
    wire::{ask, refuse},
};
use prost::{Message, Name};
use std::{
    collections::BTreeMap,
    env, fs,
    ops::Bound::Unbounded,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use ycoding_core::{
    exec,
    session::{
        autonomy::Goal,
        compaction_job::AdmitInput,
        execution::{Execution, Locations, Runner},
        lifecycle,
        orchestration::{self, Launch, LaunchInput, Prepared, Settlement},
        pending,
        prompt_cache::sha256,
        review, run_coordinator,
        store::Service,
    },
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, ObjectEncoder, event, model, parse_json, permission,
        session,
        session_compaction::Trigger,
        session_delivery::Delivery,
        session_message,
        session_orchestration::{Change, NotificationType, State},
        session_pending, stringify_json, tool_invocation,
    },
    ycoding_store::{
        self as store, KeyPart, Metadata, Options, Store,
        coordination::{Group, GroupTable, Member, MemberTable},
        native::{DatabaseKind, catalog},
        project, resources,
        session::{self as tables, Document, NewEvent, NotificationTable, SessionTable, TaskTable},
        tuple_key,
    },
};
use ycoding_protocol::{
    connection::ProtocolError,
    v5::{self, SessionSubagentRemovalStatus as Status, SessionSubagentRemovalTarget as Target},
};
use ycoding_runtime::{
    Core, Environment, LocalAuth, Server, Settled,
    connector::{Credential, Enrolled, Peer},
    standard,
};

const PARENT: &str = "ses_retire_parent";
const OTHER: &str = "ses_retire_other";
const LIST: &str = "session.subagent.list";
const REMOVE: &str = "session.subagent.removeFinished";
const ROOT: &str = "YCODING_REMOVE_FINISHED_TEST_ROOT";
const PHASE: &str = "YCODING_REMOVE_FINISHED_TEST_PHASE";
const MAX_NUMBER: u64 = 9_007_199_254_740_991;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn key(value: &str) -> Vec<u8> {
    tuple_key(&[KeyPart::String(&value.into())])
}

fn model() -> model::Ref {
    model::Ref::decode(&parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap()).unwrap()
}

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn isolated(name: &str, restart: bool, body: impl AsyncFnOnce(&mut Fixture, bool)) {
    if let Some(root) = env::var_os(ROOT) {
        let root = PathBuf::from(root);
        assert_eq!(env::current_dir().unwrap(), root.join("project"));
        let phase = env::var(PHASE).unwrap();
        let reopen = match phase.as_str() {
            "initial" => false,
            "reopen" if restart => true,
            _ => panic!("unexpected test phase"),
        };
        compio::runtime::Runtime::new().unwrap().block_on(async {
            exec::timeout(Duration::from_secs(90), async {
                let mut fixture = Box::pin(Fixture::open(&root, reopen)).await;
                Box::pin(body(&mut fixture, reopen)).await;
                Box::pin(fixture.close()).await;
            })
            .await
            .expect("finished removal did not settle");
        });
        fs::write(root.join(phase), name).unwrap();
        return;
    }
    let path = env::temp_dir().join(format!("remove-finished-{}-{name}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let root = Directory(path.canonicalize().unwrap());
    for dir in ["home", "config", "state", "cache", "data", "tmp", "project"] {
        fs::create_dir(root.0.join(dir)).unwrap();
    }
    for phase in ["initial", "reopen"]
        .into_iter()
        .take(if restart { 2 } else { 1 })
    {
        let mut command = Command::new(env::current_exe().unwrap());
        command.env_clear();
        for var in [
            "PATH",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
            "SystemRoot",
        ] {
            if let Some(value) = env::var_os(var) {
                command.env(var, value);
            }
        }
        command
            .current_dir(root.0.join("project"))
            .env("HOME", root.0.join("home"))
            .env("XDG_CONFIG_HOME", root.0.join("config"))
            .env("XDG_STATE_HOME", root.0.join("state"))
            .env("XDG_CACHE_HOME", root.0.join("cache"))
            .env("XDG_DATA_HOME", root.0.join("data"))
            .env("TMPDIR", root.0.join("tmp"))
            .env(ROOT, &root.0)
            .env(PHASE, phase)
            .args([
                "--exact",
                &format!("finished::{name}"),
                "--nocapture",
                "--test-threads=1",
            ]);
        assert!(
            child_output::status(&mut command, Some(Duration::from_secs(120)))
                .unwrap()
                .success(),
            "{name} failed during {phase}"
        );
        assert_eq!(fs::read_to_string(root.0.join(phase)).unwrap(), name);
    }
}

#[derive(Clone)]
struct PausedRunner(async_channel::Sender<session::Id>);

impl Locations for PausedRunner {
    fn get(&self, _: &session::Info) -> Result<Arc<dyn Runner>, run_coordinator::Error> {
        Ok(Arc::new(self.clone()))
    }
}

impl Runner for PausedRunner {
    fn drain(&self, mut request: run_coordinator::DrainRequest) -> run_coordinator::RunFuture {
        self.0.try_send(request.session_id).unwrap();
        Box::pin(async move {
            Err(run_coordinator::Error::Interrupted(
                request.cancellation.cancelled().await,
            ))
        })
    }
}

struct Fixture {
    store: Store,
    core: Core,
    server: Server,
    client: Client,
    started: async_channel::Receiver<session::Id>,
}

impl Fixture {
    async fn open(root: &Path, reopen: bool) -> Self {
        let path = root.join("store.redb");
        let catalog = catalog(DatabaseKind::Core);
        let store = if reopen {
            Store::open(path, Options::core(), catalog).unwrap()
        } else {
            let store =
                Store::initialize(path, Options::core(), catalog, Metadata::new([47; 16], 1))
                    .unwrap();
            let directory = root.join("project").to_str().unwrap().to_owned();
            store
                .submit(move |tx| {
                    project::ProjectTable::insert(
                        tx,
                        &project::Project {
                            id: "prj_one".into(),
                            worktree: directory.clone().into(),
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
                        },
                    )?;
                    for session in [PARENT, OTHER] {
                        let mut row = record(session);
                        row.directory = directory.clone().into();
                        SessionTable::insert(tx, &row)?;
                    }
                    tables::MessageTable::insert(
                        tx,
                        &support::message(
                            PARENT,
                            "msg_parent",
                            "synthetic",
                            1,
                            r#"{"text":"preserve this result","time":{"created":1}}"#,
                        ),
                    )?;
                    tables::reserve_sequence(tx, &PARENT.into(), 1)
                })
                .unwrap()
                .await
                .unwrap();
            store
        };
        let (paused, started) = async_channel::unbounded();
        let execution = Execution::install(
            Service::new(store.client()),
            Arc::new(PausedRunner(paused)),
            ycoding_core::job::Jobs::new(),
            None,
        )
        .unwrap();
        let mut configuration = support::configuration();
        configuration.snapshots.data = root.join("snapshots");
        configuration.helpers = None;
        let core = Core::new(
            store.client(),
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            root.join("state"),
        );
        let mut services = support::services(LocalAuth::disabled(), false);
        services.core = Some(core.clone());
        let server = start(services, standard().unwrap()).await;
        let client = Client::open(server.address(), &[]).await.unwrap();
        Self {
            store,
            core,
            server,
            client,
            started,
        }
    }

    async fn close(self) {
        drop(self.client);
        self.server.shutdown().await.unwrap();
        self.core.shutdown().await.unwrap();
        self.store.shutdown().unwrap();
    }

    async fn write(
        &self,
        change: impl FnOnce(&mut store::Write<'_>) -> Result<(), store::Error> + Send + 'static,
    ) {
        self.store.submit(change).unwrap().await.unwrap();
    }

    async fn hold_writer(
        &self,
        change: impl FnOnce(&mut store::Write<'_>) -> Result<(), store::Error> + Send + 'static,
    ) -> (std::sync::mpsc::Sender<()>, store::Receipt<()>) {
        let (entered, started) = futures_channel::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let writer = self
            .store
            .submit(move |tx| {
                entered.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(30)).unwrap();
                change(tx)
            })
            .unwrap();
        started.await.unwrap();
        (release, writer)
    }

    async fn queue_removal(&mut self, command: &str, targets: &[Target]) -> String {
        assert_eq!(self.store.write_queue_telemetry().0[0], 0);
        let sent = self
            .client
            .send(
                REMOVE,
                session_scope(PARENT),
                request(PARENT, command, targets, false).encode_to_vec(),
            )
            .await;
        exec::timeout(Duration::from_secs(15), async {
            while self.store.write_queue_telemetry().0[0] == 0 {
                exec::yield_now().await;
            }
        })
        .await
        .expect("retirement was not queued behind the held transaction");
        sent
    }

    fn session(&self, name: &str) -> tables::Session {
        self.store
            .snapshot()
            .unwrap()
            .get::<SessionTable>(&key(name))
            .unwrap()
            .unwrap()
    }

    fn task(&self, name: &str) -> tables::Task {
        self.store
            .snapshot()
            .unwrap()
            .get::<TaskTable>(&key(name))
            .unwrap()
            .unwrap()
    }

    fn terminal_input(&self, child: &str) -> session_message::Id {
        let task = self.task(child);
        let kind = match task.state.as_str() {
            Some("completed") => NotificationType::Completed,
            Some("failed") => NotificationType::Failed,
            Some("cancelled") => NotificationType::Cancelled,
            Some("lost") => NotificationType::Lost,
            _ => panic!("no terminal result for {child}"),
        };
        assert_eq!(task.parent_id.as_str(), Some(PARENT));
        Launch::new(
            &id(PARENT),
            &task.source.as_ref().unwrap().domain().unwrap(),
            task.invocation_id.as_ref().unwrap(),
        )
        .notification(task.revision, &kind)
    }

    fn admission(&self, child: &str) -> tables::AdmissionReceipt {
        let input = self.terminal_input(child);
        let pending = self.core.sessions.pending(&input).unwrap().unwrap();
        let data = session_pending::SyntheticData::decode(&pending.data).unwrap();
        let metadata = data.metadata.unwrap();
        let task = self.task(child);
        for (field, expected) in [
            ("childID", JsonValue::String(child.into())),
            ("type", JsonValue::String(task.state)),
            ("revision", JsonValue::Number(task.revision as f64)),
        ] {
            assert_eq!(metadata.get(&field.into()), Some(&expected));
        }
        let receipt = self
            .store
            .snapshot()
            .unwrap()
            .get::<tables::AdmissionReceiptTable>(&key(input.as_lossless().as_str().unwrap()))
            .unwrap()
            .unwrap();
        assert_eq!(&receipt.id, input.as_lossless());
        assert_eq!(receipt.session_id.as_str(), Some(PARENT));
        assert_eq!(receipt.type_.as_str(), Some("synthetic"));
        let text = stringify_json(&JsonValue::String(data.text));
        assert_eq!(receipt.text_digest, Some(sha256(&text).into()));
        receipt
    }

    async fn assert_removed(&self, child: &'static str) {
        let sessions = &self.core.sessions;
        assert!(sessions.get(&id(child)).unwrap().is_none());
        assert!(sessions.get_cached(&id(child)).unwrap().is_none());
        assert!(
            self.core
                .orchestration
                .list(&id(PARENT))
                .unwrap()
                .iter()
                .all(|row| row.session_id != id(child))
        );
        self.write(move |tx| {
            assert!(tables::deleted(tx, &child.into())?);
            assert!(tx.get::<SessionTable>(&key(child))?.is_none());
            assert!(tx.get::<TaskTable>(&key(child))?.is_none());
            assert!(
                tx.scan::<NotificationTable>(Unbounded, Unbounded, 1000)?
                    .iter()
                    .all(|notice| notice.task_session_id.as_str() != Some(child))
            );
            Ok(())
        })
        .await;
    }

    async fn task_change(&self, child: &str, label: &str, change: Change) {
        self.core
            .sessions
            .publish(NewEvent {
                id: format!("evt_{child}_{label}").into(),
                aggregate_id: child.into(),
                created: 10,
                type_: "session.task.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", child)
                    .field("change", &change)
                    .finish(),
            })
            .await
            .unwrap();
    }

    async fn child(&self, parent: &str, child: &str, state: State) {
        let owner = self.core.sessions.get(&id(parent)).unwrap().unwrap();
        self.core
            .sessions
            .create(NewEvent {
                id: format!("evt_{child}_created").into(),
                aggregate_id: child.into(),
                created: 2,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", child)
                    .field("parentID", parent)
                    .field("projectID", &owner.project_id)
                    .field("location", &owner.location)
                    .field("title", "Zeus")
                    .field("created", &2.0)
                    .finish(),
            })
            .await
            .unwrap();
        self.task_change(
            child,
            "launch",
            Change::Launched {
                parent_id: id(parent),
                source: tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                    message_id: session_message::Id::new("msg_parent").unwrap(),
                    call_id: format!("call_{child}").into(),
                }),
                invocation_id: format!("call_{child}").into(),
                input_id: session_message::Id::new(format!("msg_{child}")).unwrap(),
                description: "Zeus".into(),
                agent: "Zeus".into(),
                model: Box::new(model()),
                prompt_digest: "a".repeat(64).into(),
                background: true,
                delivery: Delivery::Steer,
                usage_anchor: Box::new(None),
            },
        )
        .await;
        if state != State::Starting {
            self.task_change(child, "started", Change::Started).await;
        }
        let service = &self.core.orchestration;
        let target = id(child);
        match state {
            State::Starting | State::Running => {}
            State::Paused => {
                let (paused, _) = service
                    .control(
                        &id(parent),
                        &target,
                        1,
                        self.task(child).revision as u64,
                        orchestration::LocalAction::Pause,
                    )
                    .await
                    .unwrap();
                assert_eq!(paused.state, State::Paused);
            }
            State::Waiting => {
                service
                    .question(&target, "Which result?", None)
                    .await
                    .unwrap();
            }
            State::Cancelling => {
                self.task_change(child, "cancelling", Change::CancelRequested)
                    .await
            }
            State::Cancelled => {
                service.cancel(&id(parent), &target).await.unwrap();
            }
            State::Completed => {
                service
                    .settle(
                        &target,
                        Settlement::Completed {
                            excerpt: Some("Done".into()),
                        },
                    )
                    .await
                    .unwrap();
            }
            State::Failed => {
                service
                    .settle(
                        &target,
                        Settlement::Failed {
                            error: "synthetic failure".into(),
                            excerpt: None,
                        },
                    )
                    .await
                    .unwrap();
            }
            State::Lost => {
                assert_eq!(
                    service
                        .reconcile_stale_with_processes(|| async { Ok(Vec::new()) })
                        .await
                        .unwrap(),
                    1
                );
            }
            State::Supervising => {
                let child = child.to_owned();
                self.write(move |tx| {
                    group(tx, OTHER)?;
                    MemberTable::insert(
                        tx,
                        &Member {
                            group_id: "cgrp_retire".into(),
                            session_id: PARENT.into(),
                            owner_session_id: Some(child.into()),
                        },
                    )
                })
                .await;
                service
                    .settle(&target, Settlement::Completed { excerpt: None })
                    .await
                    .unwrap();
            }
        }
        assert_eq!(service.get(&id(parent), &target).unwrap().state, state);
    }

    async fn delivered(&self, children: &[&str]) {
        for child in children {
            self.child(PARENT, child, State::Completed).await;
        }
        self.dispatch_results(children.len()).await;
        for child in children {
            self.admission(child);
        }
    }

    async fn dispatch_results(&self, count: usize) {
        let first = !self.core.execution.coordinator().is_active(&id(PARENT));
        assert_eq!(
            self.core
                .orchestration
                .dispatch_notifications()
                .await
                .unwrap(),
            count
        );
        if first {
            assert_eq!(self.started.recv().await.unwrap(), id(PARENT));
        }
    }
}

fn group(tx: &mut store::Write<'_>, master: &str) -> Result<(), store::Error> {
    GroupTable::insert(
        tx,
        &Group {
            id: "cgrp_retire".into(),
            name: "Preserved project".into(),
            revision: 1,
            master_session_id: master.into(),
            concurrency: None,
            delegated_decisions: None,
            time_created: 1,
            time_updated: 1,
            outcome: None,
        },
    )
}

async fn open_review(core: &Core, child: &str, recovery: bool) {
    let (kind, reason, origin, payload) = if recovery {
        (
            "recovery",
            "restart",
            r#"{"questionID":"qst_retire"}"#,
            r#"{"type":"recovery","tools":[{"messageID":"msg_tool","callID":"call_edit","name":"edit"}]}"#,
        )
    } else {
        (
            "question",
            "free_text",
            r#"{"requestID":"frm_retire"}"#,
            r#"{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}"#,
        )
    };
    core.reviews
        .open(review::OpenInput {
            session_id: id(child),
            kind: DomainDecode::decode(&JsonValue::String(kind.into())).unwrap(),
            reason: DomainDecode::decode(&JsonValue::String(reason.into())).unwrap(),
            choice: None,
            confidence: None,
            grades: None,
            origin: DomainDecode::decode(&parse_json(origin).unwrap()).unwrap(),
            payload: DomainDecode::decode(&parse_json(payload).unwrap()).unwrap(),
            limit: 16,
            conversion: false,
            created: now(),
        })
        .await
        .unwrap();
}

#[test]
fn holds_added_after_preview_are_reported_per_child_without_touching_the_held_work() {
    isolated(
        "holds_added_after_preview_are_reported_per_child_without_touching_the_held_work",
        false,
        async |f, _| {
            let holds = [
                ("ses_pending_input", "pending"),
                ("ses_pinned", "pinned"),
                ("ses_attempt", "recovery"),
                ("ses_bad_recovery", "recovery"),
                ("ses_open_execution", "active"),
                ("ses_goal", "goal"),
                ("ses_review", "review"),
                ("ses_restart_review", "review"),
                ("ses_waiting_permission", "resource"),
                ("ses_shell", "resource"),
                ("ses_video", "resource"),
                ("ses_suspended", "retained"),
                ("ses_model_change", "pending"),
                ("ses_compaction", "pending"),
                ("ses_project_owner", "reference"),
                ("ses_project_member", "reference"),
                ("ses_fork_source", "reference"),
                ("ses_missing_notice", "notification"),
                ("ses_old_notice", "notification"),
                ("ses_child_owner", "descendants"),
                ("ses_task_owner", "descendants"),
            ];
            Box::pin(f.delivered(&holds.map(|(child, _)| child))).await;
            let initial = preview(&mut f.client).await;
            assert_eq!(initial.len(), holds.len());
            let frozen = holds.map(|(child, _)| displayed(&initial[child], None));
            let sessions = &f.core.sessions;
            assert!(
                sessions
                    .change(&id("ses_pinned"), lifecycle::Change::Pin)
                    .await
                    .unwrap()
            );
            let fork = Box::pin(sessions.fork(&id("ses_fork_source"), None))
                .await
                .unwrap();
            f.core
                .autonomy
                .set_goal(&id("ses_goal"), Goal::new("Still owed", None, None))
                .await
                .unwrap();
            sessions
                .admit_input(pending::Request {
                    id: session_message::Id::new("msg_queued").unwrap(),
                    session_id: id("ses_pending_input"),
                    input: session_pending::Message::decode(
                        &parse_json(
                            r#"{"type":"user","data":{"text":"keep this"},"delivery":"queue"}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                    event_id: event::Id::new("evt_queued").unwrap(),
                    created: now(),
                })
                .await
                .unwrap();
            let pending = sessions.pending_list(&id("ses_pending_input")).unwrap();
            assert_eq!(pending.len(), 1);
            open_review(&f.core, "ses_review", false).await;
            open_review(&f.core, "ses_restart_review", true).await;
            let reviews = f.core.reviews.list(&id(PARENT)).unwrap();
            assert_eq!(reviews.len(), 2);
            let (_, location) = f
                .core
                .locations
                .session_async(&id("ses_waiting_permission"))
                .await
                .unwrap();
            let approval = location
                .permissions
                .ask(
                    permission::Request {
                        id: permission::Id::new("per_retire").unwrap(),
                        session_id: id("ses_waiting_permission"),
                        action: "external_directory".into(),
                        resources: vec!["/outside/*".into()],
                        save: None,
                        metadata: None,
                        source: None,
                        escalation: None,
                        coordination_escalation: None,
                        root_session_id: None,
                        created: None,
                    },
                    None,
                )
                .unwrap();
            let wait = approval.wait.expect("manual approval must remain open");
            let permissions = location.permissions.list();
            assert_eq!(permissions.len(), 1);
            for (child, kind, data) in [
                (
                    "ses_open_execution",
                    "session.execution.started.1",
                    r#"{"sessionID":"ses_open_execution"}"#,
                ),
                (
                    "ses_bad_recovery",
                    "session.execution.failed.1",
                    r#"{"sessionID":"ses_bad_recovery","error":{"type":"recovery_invalid","message":"cannot verify outcome"}}"#,
                ),
            ] {
                sessions
                    .publish(NewEvent {
                        id: format!("evt_{child}_hold").into(),
                        aggregate_id: child.into(),
                        created: now(),
                        type_: kind.into(),
                        data: parse_json(data).unwrap(),
                    })
                    .await
                    .unwrap();
            }
            f.child("ses_task_owner", "ses_only_task_link", State::Running)
                .await;
            let missing = tables::notification_by_transition(
                &f.store.snapshot().unwrap(),
                &"ses_missing_notice".into(),
                &"completed".into(),
                2,
            )
            .unwrap()
            .unwrap();
            f.write(move |tx| {
                orchestration::mark_attempt(tx, &"ses_attempt".into(), true)?;
                let mut suspended = tx.get::<SessionTable>(&key("ses_suspended"))?.unwrap();
                suspended.time_suspended = Some(25);
                SessionTable::put(tx, &suspended)?;
                let mut dependent = record("ses_only_session_link");
                dependent.parent_id = Some("ses_child_owner".into());
                SessionTable::insert(tx, &dependent)?;
                let mut task_link = tx.get::<SessionTable>(&key("ses_only_task_link"))?.unwrap();
                task_link.parent_id = Some(OTHER.into());
                SessionTable::put(tx, &task_link)?;
                group(tx, "ses_project_owner")?;
                MemberTable::insert(
                    tx,
                    &Member {
                        group_id: "cgrp_retire".into(),
                        session_id: "ses_project_member".into(),
                        owner_session_id: None,
                    },
                )?;
                resources::ShellTable::insert(
                    tx,
                    &resources::Shell {
                        id: "shl_retire".into(),
                        session_id: Some("ses_shell".into()),
                        pid: 999_999,
                        process_started: None,
                        owner_pid: 999_998,
                        owner_started: "synthetic".into(),
                        notice_pending: 1,
                        time_created: 20,
                        time_lost: Some(21),
                        start_seq: 0,
                    },
                )?;
                let value = Document::new(JsonValue::Bool(true))?;
                resources::set_kv(
                    tx,
                    &format!("{}pending", tables::video_job_prefix(&"ses_video".into())).into(),
                    &value,
                    25,
                )?;
                resources::set_kv(tx, &r#"model-intent:"ses_model_change""#.into(), &value, 25)?;
                assert!(tx.delete::<NotificationTable>(&key(missing.id.as_str().unwrap()))?);
                NotificationTable::insert(
                    tx,
                    &tables::Notification {
                        id: "ntf_old_undelivered".into(),
                        task_session_id: "ses_old_notice".into(),
                        parent_id: PARENT.into(),
                        type_: "progress".into(),
                        revision: 1,
                        excerpt: Some("pending".into()),
                        delivered: 0,
                        time_created: 8,
                        time_delivered: None,
                    },
                )?;
                tables::MessageTable::insert(
                    tx,
                    &support::message(
                        "ses_compaction",
                        "msg_compact_pending",
                        "synthetic",
                        1,
                        r#"{"text":"pending summary","time":{"created":1}}"#,
                    ),
                )
            })
            .await;
            let (revision, _) = sessions
                .ensure_compaction_revision(&id("ses_compaction"), now())
                .await
                .unwrap();
            let job = sessions
                .compaction_admit(
                    AdmitInput {
                        id: None,
                        session: id("ses_compaction"),
                        trigger: Trigger::Manual,
                        requested_through_message: session_message::Id::new("msg_compact_pending")
                            .unwrap(),
                        requested_through_seq: 1,
                        base_context_revision: revision,
                        target_max_input_tokens: 1024,
                        config_digest: "b".repeat(64),
                        pressure: None,
                    },
                    now(),
                )
                .await
                .unwrap();
            let guarded = preview(&mut f.client).await;
            assert_eq!(guarded.len(), holds.len());
            for ((child, reason), target) in holds.iter().zip(&frozen) {
                assert_eq!(&displayed(&guarded[*child], Some(reason)), target);
            }
            let originals = holds
                .iter()
                .map(|(child, _)| (f.session(child), f.task(child)))
                .collect::<Vec<_>>();
            let expected = holds.map(|(_, reason)| refused(reason));
            check(
                &confirm(&mut f.client, "holds", &frozen, false).await,
                false,
                &expected,
            );
            assert_eq!(preview(&mut f.client).await, guarded);
            for ((child, _), (session, task)) in holds.iter().zip(originals) {
                assert_eq!(f.session(child), session, "Session changed for {child}");
                assert_eq!(f.task(child), task, "task changed for {child}");
            }
            assert_eq!(f.core.reviews.list(&id(PARENT)).unwrap(), reviews);
            assert_eq!(location.permissions.list(), permissions);
            assert_eq!(
                sessions.pending_list(&id("ses_pending_input")).unwrap(),
                pending
            );
            assert_eq!(sessions.get(&fork.id).unwrap(), Some(fork));
            assert!(
                sessions
                    .get(&id("ses_only_session_link"))
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                f.task("ses_only_task_link").parent_id.as_str(),
                Some("ses_task_owner")
            );
            let snapshot = f.store.snapshot().unwrap();
            assert_eq!(
                snapshot
                    .get::<tables::JobTable>(&key(job.id.as_str().unwrap()))
                    .unwrap(),
                Some(job)
            );
            assert!(
                snapshot
                    .get::<resources::ShellTable>(&key("shl_retire"))
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                snapshot
                    .get::<NotificationTable>(&key("ntf_old_undelivered"))
                    .unwrap()
                    .unwrap()
                    .delivered,
                0
            );
            assert!(
                snapshot
                    .get::<GroupTable>(&key("cgrp_retire"))
                    .unwrap()
                    .is_some()
            );
            drop(snapshot);
            location
                .permissions
                .reply(&approval.id, permission::Reply("once".into()), None)
                .unwrap();
            wait.await.unwrap().unwrap();
            displayed(
                &preview(&mut f.client).await["ses_waiting_permission"],
                None,
            );
        },
    );
}

fn list_request(cursor: Option<v5::LosslessString>) -> v5::SessionSubagentListRequest {
    v5::SessionSubagentListRequest {
        params: v5::SessionSubagentListRequestParams {
            parent_id: text(PARENT),
        },
        query: v5::SessionSubagentListQuery {
            limit: Some(10),
            cursor,
        },
    }
}

async fn preview(client: &mut Client) -> BTreeMap<String, v5::SessionOrchestrationTask> {
    let mut rows = BTreeMap::new();
    let mut next = None;
    let mut summary = None;
    loop {
        let result: v5::SessionSubagentListResult =
            ask(client, LIST, session_scope(PARENT), list_request(next)).await;
        let page = result.data;
        assert_eq!(summary.get_or_insert(page.summary), &page.summary);
        assert!(page.data.items.len() <= 10);
        for row in page.data.items {
            assert_eq!(units(&row.parent_id), PARENT);
            assert!(row.run.is_some_and(|run| run > 0));
            assert!(row.retirement.is_some());
            assert!(
                rows.insert(units(&row.session_id), row).is_none(),
                "duplicate child across pages"
            );
        }
        next = page.cursor.next;
        if next.is_none() {
            assert_eq!(rows.len() as u64, page.summary.total);
            return rows;
        }
        assert!((rows.len() as u64) < page.summary.total);
    }
}

fn displayed(row: &v5::SessionOrchestrationTask, reason: Option<&str>) -> Target {
    assert_eq!(
        row.retirement,
        Some(v5::SessionSubagentRetirement {
            eligible: reason.is_none(),
            reason: reason.map(text),
        }),
        "preview for {}",
        units(&row.session_id)
    );
    Target {
        child_id: row.session_id.clone(),
        revision: row.revision,
        run: row.run.unwrap(),
    }
}

fn request(
    parent: &str,
    command: &str,
    targets: &[Target],
    receipt_only: bool,
) -> v5::SessionSubagentRemoveFinishedRequest {
    v5::SessionSubagentRemoveFinishedRequest {
        params: v5::SessionSubagentRemoveFinishedRequestParams {
            session_id: text(parent),
            command_id: text(command),
        },
        payload: v5::SessionSubagentRemoveFinishedRequestPayload {
            receipt_only,
            targets: targets.to_vec(),
        },
    }
}

async fn confirm(
    client: &mut Client,
    command: &str,
    targets: &[Target],
    receipt_only: bool,
) -> v5::SessionSubagentRemovalReceipt {
    let result: v5::SessionSubagentRemoveFinishedResult = ask(
        client,
        REMOVE,
        session_scope(PARENT),
        request(PARENT, command, targets, receipt_only),
    )
    .await;
    assert_eq!(result.data.command_id, text(command));
    assert_eq!(result.data.results.len(), targets.len());
    for (outcome, target) in result.data.results.iter().zip(targets) {
        assert_eq!(outcome.child_id, target.child_id);
        assert_eq!(outcome.revision, target.revision);
        assert_eq!(outcome.run, target.run);
    }
    result.data
}

fn check(
    receipt: &v5::SessionSubagentRemovalReceipt,
    replayed: bool,
    expected: &[(Status, Option<&str>)],
) {
    assert_eq!(receipt.replayed, replayed);
    assert_eq!(receipt.results.len(), expected.len());
    for (row, (status, reason)) in receipt.results.iter().zip(expected) {
        assert_eq!(
            row.status,
            *status as i32,
            "outcome for {}: {:?}",
            units(&row.child_id),
            row.reason
        );
        assert_eq!(
            row.reason,
            reason.map(text),
            "reason for {}",
            units(&row.child_id)
        );
    }
}

async fn conflict(
    client: &mut Client,
    parent: &str,
    command: &str,
    targets: &[Target],
    receipt_only: bool,
) {
    let _: v5::ConflictError = refuse(
        client,
        REMOVE,
        session_scope(parent),
        request(parent, command, targets, receipt_only),
    )
    .await;
}

const REMOVED: (Status, Option<&str>) = (Status::Removed, None);
const ALREADY: (Status, Option<&str>) = (Status::AlreadyRemoved, None);

fn refused(reason: &str) -> (Status, Option<&str>) {
    (Status::Refused, Some(reason))
}

#[test]
fn preview_delivery_and_ordered_removal_preserve_parent_and_live_sibling() {
    isolated(
        "preview_delivery_and_ordered_removal_preserve_parent_and_live_sibling",
        false,
        async |f, _| {
            let file = env::current_dir().unwrap().join("shared-result.txt");
            fs::write(&file, b"shared evidence").unwrap();
            for (child, state) in [
                ("ses_zeus_one", State::Completed),
                ("ses_zeus_two", State::Failed),
                ("ses_cancelled", State::Cancelled),
            ] {
                f.child(PARENT, child, state).await;
            }
            let before = f.session(PARENT);
            let notices = || {
                f.store
                    .snapshot()
                    .unwrap()
                    .scan::<NotificationTable>(Unbounded, Unbounded, 10)
                    .unwrap()
            };
            let owed = notices();
            assert_eq!(owed.len(), 3);
            assert!(owed.iter().all(|notice| notice.delivered == 0));
            assert!(f.core.locations.cached().is_empty());
            let rows = preview(&mut f.client).await;
            assert_eq!(rows.len(), 3);
            assert_eq!(rows["ses_zeus_one"].agent, rows["ses_zeus_two"].agent);
            assert_eq!(units(&rows["ses_zeus_one"].description), "Zeus");
            assert_eq!(
                rows["ses_zeus_one"].description,
                rows["ses_zeus_two"].description
            );
            assert_ne!(
                rows["ses_zeus_one"].session_id,
                rows["ses_zeus_two"].session_id
            );
            let blocked = rows
                .values()
                .map(|row| displayed(row, Some("notification")))
                .collect::<Vec<_>>();
            assert_eq!(preview(&mut f.client).await, rows);
            assert_eq!(f.session(PARENT), before);
            assert_eq!(notices(), owed);
            assert!(f.core.execution.active().is_empty());
            check(
                &confirm(&mut f.client, "before-delivery", &blocked, false).await,
                false,
                &[refused("notification"); 3],
            );
            assert_eq!(notices(), owed);
            assert!(f.core.locations.cached().is_empty());
            f.dispatch_results(3).await;
            let admitted =
                ["ses_zeus_one", "ses_zeus_two", "ses_cancelled"].map(|child| f.admission(child));
            assert_ne!(admitted[0].id, admitted[1].id);
            assert_eq!(
                f.core.orchestration.dispatch_notifications().await.unwrap(),
                0
            );
            assert_eq!(f.core.sessions.pending_list(&id(PARENT)).unwrap().len(), 3);
            assert_eq!(
                f.core
                    .sessions
                    .promote_steers(&id(PARENT), now())
                    .await
                    .unwrap(),
                3
            );
            let transcript = f.core.sessions.transcript(&id(PARENT)).unwrap();
            assert_eq!(transcript.len(), 4);
            let rows = preview(&mut f.client).await;
            let selected = ["ses_zeus_two", "ses_cancelled", "ses_zeus_one"]
                .map(|child| displayed(&rows[child], None));
            assert_eq!(
                selected
                    .each_ref()
                    .map(|target| (target.revision, target.run)),
                [(2, 1), (3, 1), (2, 1)]
            );
            check(
                &confirm(&mut f.client, "before-delivery", &blocked, false).await,
                true,
                &[refused("notification"); 3],
            );

            let (_, location) = f.core.locations.session_async(&id(PARENT)).await.unwrap();
            let live = f
                .core
                .orchestration
                .launch(LaunchInput {
                    parent_id: id(PARENT),
                    source: tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                        message_id: session_message::Id::new("msg_parent").unwrap(),
                        call_id: "call_live".into(),
                    }),
                    invocation_id: "call_live".into(),
                    description: "Zeus".into(),
                    prompt: "Wait for the result".into(),
                    depth_limit: 1,
                    prepared: Prepared {
                        agent: "explore".into(),
                        caller_permissions: Default::default(),
                        model: model(),
                        profile_binding: None,
                    },
                    guardrails: location.guardrails.clone(),
                })
                .await
                .unwrap()
                .session_id;
            assert_eq!(f.started.recv().await.unwrap(), live);
            let coordinator = f.core.execution.coordinator();
            let parent_generation = coordinator.interruptible_generation(&id(PARENT)).unwrap();
            let live_generation = coordinator.interruptible_generation(&live).unwrap();
            let pending = f.core.sessions.pending_list(&live).unwrap();
            assert_eq!(pending.len(), 1);
            f.delivered(&["ses_after_preview"]).await;
            let after_preview = f.task("ses_after_preview");
            let revision = f.session(PARENT).orchestration_revision;
            let result = confirm(&mut f.client, "shown-only", &selected, false).await;
            check(&result, false, &[REMOVED; 3]);
            for child in ["ses_zeus_two", "ses_cancelled", "ses_zeus_one"] {
                f.assert_removed(child).await;
            }
            let page: v5::SessionSubagentListResult = ask(
                &mut f.client,
                LIST,
                session_scope(PARENT),
                list_request(None),
            )
            .await;
            assert_eq!(
                page.data.summary,
                v5::SessionOrchestrationSummary {
                    total: 2,
                    active: 1,
                    running: 1,
                    waiting: 0,
                    paused: Some(0),
                    failed: Some(0),
                }
            );
            assert_eq!(page.data.data.items.len(), 2);
            assert_eq!(
                units(&page.data.data.items[0].session_id),
                live.as_lossless().as_str().unwrap()
            );
            displayed(&page.data.data.items[0], Some("active"));
            assert_eq!(
                units(&page.data.data.items[1].session_id),
                "ses_after_preview"
            );
            assert_eq!(f.task("ses_after_preview"), after_preview);
            assert_eq!(
                coordinator.interruptible_generation(&live),
                Some(live_generation)
            );
            assert_eq!(
                coordinator.interruptible_generation(&id(PARENT)),
                Some(parent_generation)
            );
            assert_eq!(f.core.sessions.pending_list(&live).unwrap(), pending);
            assert_eq!(f.core.sessions.transcript(&id(PARENT)).unwrap(), transcript);
            for receipt in admitted {
                let input = session_message::Id::new(receipt.id.clone()).unwrap();
                assert_eq!(
                    f.core
                        .sessions
                        .admission(&id(PARENT), &input, "synthetic")
                        .unwrap(),
                    Some(receipt)
                );
            }
            assert_eq!(f.session(PARENT).orchestration_revision, revision + 3);
            assert_eq!(fs::read(file).unwrap(), b"shared evidence");
            assert!(f.started.is_empty());
            f.core
                .orchestration
                .cancel(&id(PARENT), &live)
                .await
                .unwrap();
        },
    );
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn target(child: &str, revision: u64, run: u64) -> Target {
    Target {
        child_id: text(child),
        revision,
        run,
    }
}

#[test]
fn validation_rejects_the_whole_selection_without_spending_the_command() {
    isolated(
        "validation_rejects_the_whole_selection_without_spending_the_command",
        false,
        async |f, _| {
            const CHILD: &str = "ses_limit";
            f.delivered(&[CHILD]).await;
            let row = f.task(CHILD);
            let eligible = displayed(&preview(&mut f.client).await[CHILD], None);
            let command = "🧪".repeat(64);
            let mut hundred = (0..99)
                .map(|n| target(&format!("ses_absent_{n}"), 0, 1))
                .collect::<Vec<_>>();
            hundred[0] = target("ses_upper_bound", MAX_NUMBER, MAX_NUMBER);
            hundred.insert(0, eligible.clone());
            let mut oversized = hundred.clone();
            oversized.push(target("ses_excess", 0, 1));
            let one = std::slice::from_ref(&eligible);
            let overlong = format!("{command}a");
            for malformed in [
                request(PARENT, "", one, false),
                request(PARENT, &overlong, one, false),
                request(PARENT, &command, &[], false),
                request(PARENT, &command, &oversized, false),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target("", 2, 1)],
                    false,
                ),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target("ses_invalid", 2, 0)],
                    false,
                ),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target("ses_invalid", MAX_NUMBER + 1, 1)],
                    false,
                ),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target("ses_invalid", 2, MAX_NUMBER + 1)],
                    false,
                ),
            ] {
                let encoded = malformed.encode_to_vec();
                assert!(
                    ycoding_protocol::validate_binary(
                        &v5::SessionSubagentRemoveFinishedRequest::full_name(),
                        &encoded
                    )
                    .is_err()
                );
                assert_eq!(
                    f.client
                        .call_result(REMOVE, session_scope(PARENT), encoded)
                        .await,
                    Err(ProtocolError::Malformed)
                );
            }
            for invalid in [
                request(PARENT, "  \t ", one, false),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), eligible.clone()],
                    false,
                ),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target(CHILD, 3, 2)],
                    false,
                ),
                request(
                    PARENT,
                    &command,
                    &[eligible.clone(), target("msg_wrong_kind", 2, 1)],
                    false,
                ),
                request(OTHER, &command, one, false),
            ] {
                let _: v5::InvalidRequestError =
                    refuse(&mut f.client, REMOVE, session_scope(PARENT), invalid).await;
            }
            let _: v5::SessionNotFoundError = refuse(
                &mut f.client,
                REMOVE,
                session_scope("ses_missing"),
                request("ses_missing", &command, one, false),
            )
            .await;
            conflict(&mut f.client, PARENT, &command, &hundred, true).await;
            assert_eq!(f.task(CHILD), row);
            let mut expected = [refused("notChild"); 100];
            expected[0] = REMOVED;
            let receipt = confirm(&mut f.client, &command, &hundred, false).await;
            check(&receipt, false, &expected);
            check(
                &confirm(&mut f.client, &command, &hundred, true).await,
                true,
                &expected,
            );
            f.assert_removed(CHILD).await;
        },
    );
}

#[test]
fn only_the_current_parent_and_exact_managed_leaf_can_be_removed() {
    isolated(
        "only_the_current_parent_and_exact_managed_leaf_can_be_removed",
        false,
        async |f, _| {
            f.delivered(&[
                "ses_guarded",
                "ses_unselected",
                "ses_owner_changed",
                "ses_indirect",
            ])
            .await;
            let rows = preview(&mut f.client).await;
            let selected = ["ses_guarded", "ses_owner_changed", "ses_indirect"]
                .map(|name| displayed(&rows[name], None));
            f.child(OTHER, "ses_other_child", State::Completed).await;
            f.child("ses_indirect", "ses_grandchild", State::Completed)
                .await;
            f.write(|tx| {
                let mut changed = tx.get::<SessionTable>(&key("ses_owner_changed"))?.unwrap();
                changed.parent_id = Some(OTHER.into());
                SessionTable::put(tx, &changed)?;
                let mut unmanaged = record("ses_unmanaged");
                unmanaged.parent_id = Some(PARENT.into());
                SessionTable::insert(tx, &unmanaged)
            })
            .await;
            let wanted = [
                target("ses_unknown", 2, 1),
                target("ses_other_child", 2, 1),
                target(PARENT, 2, 1),
                target("ses_grandchild", 2, 1),
                selected[1].clone(),
                target("ses_unmanaged", 2, 1),
                selected[0].clone(),
                selected[2].clone(),
                target(OTHER, 2, 1),
            ];
            let mut expected = [refused("notChild"); 9];
            expected[6] = REMOVED;
            expected[7] = refused("descendants");
            let original = [
                "ses_other_child",
                "ses_owner_changed",
                "ses_grandchild",
                "ses_unselected",
                "ses_indirect",
            ]
            .map(|child| f.task(child));
            let receipt = confirm(&mut f.client, "scope", &wanted, false).await;
            check(&receipt, false, &expected);
            f.assert_removed("ses_guarded").await;
            for task in original {
                assert_eq!(f.task(task.session_id.as_str().unwrap()), task);
            }
            for name in [
                OTHER,
                PARENT,
                "ses_unmanaged",
                "ses_indirect",
                "ses_other_child",
                "ses_grandchild",
                "ses_owner_changed",
            ] {
                assert_eq!(f.session(name).id.as_str(), Some(name));
            }
            assert_eq!(f.session("ses_owner_changed").parent_id, Some(OTHER.into()));
            assert_eq!(
                f.session("ses_grandchild").parent_id,
                Some("ses_indirect".into())
            );
            let stale = f
                .core
                .sessions
                .publish(NewEvent {
                    id: "evt_late_retired".into(),
                    aggregate_id: "ses_guarded".into(),
                    created: 999,
                    type_: "session.task.updated.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", "ses_guarded")
                        .field("change", &Change::Started)
                        .finish(),
                })
                .await;
            assert!(matches!(
                stale,
                Err(store::Error::Domain {
                    kind: "aggregate_deleted",
                    ..
                })
            ));
            assert_eq!(
                f.core.orchestration.dispatch_notifications().await.unwrap(),
                2
            );
            f.assert_removed("ses_guarded").await;
        },
    );
}

#[test]
fn remote_and_mismatched_clients_cannot_preview_or_retire() {
    isolated(
        "remote_and_mismatched_clients_cannot_preview_or_retire",
        false,
        async |f, _| {
            f.delivered(&["ses_local_only"]).await;
            let rows = preview(&mut f.client).await;
            let selected = [displayed(&rows["ses_local_only"], None)];
            let mut services = support::services(LocalAuth::disabled(), false);
            services.core = Some(f.core.clone());
            let environment = Arc::new(Environment {
                services,
                urls: vec![],
                subscriptions: Default::default(),
                uploads: Default::default(),
            });
            let dispatcher = standard().unwrap();
            let peer = Peer::authenticate(
                &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
                &Credential::new(
                    "test".into(),
                    now() + 60_000,
                    "https://relay.invalid".into(),
                    "device-a".into(),
                ),
                now(),
            )
            .unwrap();
            let rpc = |name: &str, payload: Vec<u8>| v5::Request {
                request_id: format!("request-{}", support::operation(name).operation_id),
                operation_id: support::operation(name).operation_id,
                scope: session_scope(PARENT),
                payload,
            };
            assert!(dispatcher.greeted("old", &[0; 32]));
            let list = rpc(LIST, list_request(None).encode_to_vec());
            let remove = rpc(
                REMOVE,
                request(PARENT, "local-only", &selected, false).encode_to_vec(),
            );
            let mut unchanged = rows["ses_local_only"].clone();
            unchanged.retirement = None;
            for reply in [
                dispatcher
                    .invoke_remote(environment.clone(), "remote".into(), &peer, list.clone())
                    .await,
                dispatcher
                    .invoke(environment.clone(), "old".into(), list)
                    .await,
            ] {
                let Some(Settled::Result(result)) = reply else {
                    panic!("expected list settlement")
                };
                let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
                    panic!("existing list must remain accessible")
                };
                let page =
                    v5::SessionSubagentListResult::decode(payload.payload.as_slice()).unwrap();
                assert_eq!(page.data.data.items, std::slice::from_ref(&unchanged));
            }
            assert!(
                dispatcher
                    .invoke_remote(environment.clone(), "remote".into(), &peer, remove.clone())
                    .await
                    .is_none()
            );
            let Some(Settled::Result(result)) =
                dispatcher.invoke(environment, "old".into(), remove).await
            else {
                panic!("missing older-peer refusal")
            };
            let Some(v5::result::Outcome::Error(payload)) = result.outcome else {
                panic!("older peer bypassed retirement guards")
            };
            assert_eq!(payload.type_name, v5::ForbiddenError::full_name());
            conflict(&mut f.client, PARENT, "local-only", &selected, true).await;
            assert_eq!(preview(&mut f.client).await, rows);
            check(
                &confirm(&mut f.client, "local-only", &selected, false).await,
                false,
                &[REMOVED],
            );
            f.assert_removed("ses_local_only").await;
        },
    );
}

#[test]
fn stale_revision_or_run_and_an_in_progress_resume_never_interrupt_or_expand_selection() {
    isolated(
        "stale_revision_or_run_and_an_in_progress_resume_never_interrupt_or_expand_selection",
        false,
        async |f, _| {
            const LIVE: &str = "ses_resumed";
            const RESERVED: &str = "ses_transition";
            f.delivered(&[LIVE, RESERVED, "ses_revision", "ses_run", "ses_ok"])
                .await;
            let rows = preview(&mut f.client).await;
            let mut frozen = [LIVE, "ses_revision", "ses_ok", "ses_run", RESERVED]
                .map(|child| displayed(&rows[child], None));
            frozen[1].revision -= 1;
            frozen[3].run += 1;
            let resumed: v5::SessionSubagentMessageResult = ask(
                &mut f.client,
                "session.subagent.message",
                session_scope(PARENT),
                v5::SessionSubagentMessageRequest {
                    params: v5::SessionSubagentMessageRequestParams {
                        parent_id: text(PARENT),
                        child_id: text(LIVE),
                    },
                    payload: v5::SessionSubagentMessage {
                        expected_run: Some(1),
                        message_id: text("msg_resume"),
                        text: text("Another step"),
                        delivery:
                            v5::SessionSubagentMessageDelivery::SessionsubagentmessageDeliverySteer
                                as i32,
                    },
                },
            )
            .await;
            assert!(resumed.data.retirement.is_none());
            assert_eq!((resumed.data.revision, resumed.data.run), (3, Some(2)));
            assert_eq!(f.started.recv().await.unwrap(), id(LIVE));
            let coordinator = f.core.execution.coordinator();
            let guard = coordinator.transition(&id(RESERVED)).await.unwrap();
            let generation = coordinator.interruptible_generation(&id(LIVE)).unwrap();
            let pending = f.core.sessions.pending_list(&id(LIVE)).unwrap();
            assert_eq!(pending.len(), 1);
            let current = preview(&mut f.client).await;
            assert_eq!(
                displayed(&current[LIVE], Some("active")),
                target(LIVE, 3, 2)
            );
            assert_eq!(displayed(&current[RESERVED], Some("active")), frozen[4]);
            let result = confirm(&mut f.client, "stale", &frozen, false).await;
            check(
                &result,
                false,
                &[
                    refused("changed"),
                    refused("changed"),
                    REMOVED,
                    refused("changed"),
                    refused("active"),
                ],
            );
            f.assert_removed("ses_ok").await;
            assert_eq!(
                coordinator.interruptible_generation(&id(LIVE)),
                Some(generation)
            );
            assert_eq!(f.core.sessions.pending_list(&id(LIVE)).unwrap(), pending);
            assert_eq!(f.task(LIVE).state.as_str(), Some("running"));
            assert_eq!(f.task("ses_run").revision, 2);
            assert_eq!(f.task("ses_revision").revision, 2);
            drop(guard);
            let protected = preview(&mut f.client).await;
            assert_eq!(displayed(&protected[RESERVED], None), frozen[4]);
            assert_eq!(
                coordinator.interruptible_generation(&id(LIVE)),
                Some(generation)
            );
            f.core
                .orchestration
                .cancel(&id(PARENT), &id(LIVE))
                .await
                .unwrap();
        },
    );
}

#[test]
fn a_new_inbound_fork_and_revoked_delivery_win_inside_the_writer() {
    isolated(
        "a_new_inbound_fork_and_revoked_delivery_win_inside_the_writer",
        false,
        async |f, _| {
            const FORKED: &str = "ses_late_fork";
            const RESULT: &str = "ses_undelivered";
            const DEPENDENT: &str = "ses_late_dependent";
            f.delivered(&[FORKED, RESULT, DEPENDENT]).await;
            f.write(|tx| SessionTable::insert(tx, &record("ses_existing_root")))
                .await;
            let initial = preview(&mut f.client).await;
            let targets = [FORKED, RESULT, DEPENDENT].map(|name| displayed(&initial[name], None));
            let mut notification = tables::notification_by_transition(
                &f.store.snapshot().unwrap(),
                &RESULT.into(),
                &"completed".into(),
                2,
            )
            .unwrap()
            .unwrap();
            assert_eq!(notification.delivered, 1);
            let (release, writer) = f
                .hold_writer(move |tx| {
                    let mut fork = tx.get::<SessionTable>(&key(OTHER))?.unwrap();
                    fork.fork_session_id = Some(FORKED.into());
                    fork.fork_seq = Some(1);
                    SessionTable::put(tx, &fork)?;
                    let mut dependent = tx.get::<SessionTable>(&key("ses_existing_root"))?.unwrap();
                    dependent.parent_id = Some(DEPENDENT.into());
                    SessionTable::put(tx, &dependent)?;
                    notification.delivered = 0;
                    notification.time_delivered = None;
                    NotificationTable::put(tx, &notification)
                })
                .await;
            let sent = f.queue_removal("writer-race", &targets).await;
            release.send(()).unwrap();
            writer.await.unwrap();
            let receipt: v5::SessionSubagentRemoveFinishedResult =
                success(f.client.settle(&sent).await);
            let first_reason = receipt.data.results[0].reason.as_ref().map(units).unwrap();
            assert!(matches!(first_reason.as_str(), "retained" | "reference"));
            check(
                &receipt.data,
                false,
                &[
                    refused(&first_reason),
                    refused("notification"),
                    refused("descendants"),
                ],
            );
            let after = preview(&mut f.client).await;
            for (i, (child, reason)) in [
                (FORKED, "reference"),
                (RESULT, "notification"),
                (DEPENDENT, "descendants"),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(displayed(&after[child], Some(reason)), targets[i]);
            }
            assert_eq!(
                f.session(OTHER).fork_session_id.as_ref().unwrap().as_str(),
                Some(FORKED)
            );
            assert_eq!(
                f.session("ses_existing_root")
                    .parent_id
                    .as_ref()
                    .unwrap()
                    .as_str(),
                Some(DEPENDENT)
            );
            let recorded = confirm(&mut f.client, "writer-race", &targets, true).await;
            assert!(recorded.replayed);
            assert_eq!(recorded.results, receipt.data.results);
        },
    );
}

#[test]
fn simultaneous_identical_confirmations_delete_once_and_replay_the_original_outcomes() {
    isolated(
        "simultaneous_identical_confirmations_delete_once_and_replay_the_original_outcomes",
        false,
        async |f, _| {
            f.delivered(&["ses_repeat", "ses_refused"]).await;
            let rows = preview(&mut f.client).await;
            let selection =
                ["ses_repeat", "ses_refused"].map(|child| displayed(&rows[child], None));
            f.core
                .sessions
                .change(&id("ses_refused"), lifecycle::Change::Pin)
                .await
                .unwrap();
            let before = f.session(PARENT).orchestration_revision;
            let mut other = Client::open(f.server.address(), &[]).await.unwrap();
            let (a, b) = futures_util::join!(
                confirm(&mut f.client, "duplicate", &selection, false),
                confirm(&mut other, "duplicate", &selection, false),
            );
            assert_ne!(a.replayed, b.replayed);
            assert_eq!(a.results, b.results);
            check(
                if a.replayed { &b } else { &a },
                false,
                &[REMOVED, refused("pinned")],
            );
            f.assert_removed("ses_repeat").await;
            assert_eq!(f.session(PARENT).orchestration_revision, before + 1);
            assert!(f.session("ses_refused").time_pinned.is_some());
            let fresh = confirm(&mut other, "new-confirmation", &selection, false).await;
            check(&fresh, false, &[ALREADY, refused("pinned")]);
            assert_eq!(f.session(PARENT).orchestration_revision, before + 1);
        },
    );
}

#[test]
fn lost_acknowledgment_reconciles_exact_ordered_receipts_after_restart() {
    isolated(
        "lost_acknowledgment_reconciles_exact_ordered_receipts_after_restart",
        true,
        async |f, reopen| {
            const REMOVED_CHILD: &str = "ses_lost_ack";
            const REFUSED_CHILD: &str = "ses_pin_at_commit";
            const KEPT: &str = "ses_never_confirmed";
            let frozen = [target(REFUSED_CHILD, 2, 1), target(REMOVED_CHILD, 2, 1)];
            let unconfirmed = [target(KEPT, 2, 1)];
            if !reopen {
                f.delivered(&[REMOVED_CHILD, REFUSED_CHILD, KEPT]).await;
                let rows = preview(&mut f.client).await;
                assert_eq!(
                    frozen,
                    [REFUSED_CHILD, REMOVED_CHILD].map(|child| displayed(&rows[child], None))
                );
                assert_eq!(unconfirmed[0], displayed(&rows[KEPT], None));
                assert!(
                    f.core
                        .sessions
                        .change(&id(REFUSED_CHILD), lifecycle::Change::Pin)
                        .await
                        .unwrap()
                );
                conflict(&mut f.client, PARENT, "lost-ack", &frozen, true).await;
                conflict(&mut f.client, PARENT, "missing-ack", &unconfirmed, true).await;
                assert_eq!(f.task(REMOVED_CHILD).revision, 2);
                let (sent, committed) = async_channel::bounded(1);
                let _observer = f.store.observe_projections(move |_, _, events, _| {
                    if events.iter().any(|event| {
                        event.aggregate_id.as_str() == Some(REMOVED_CHILD)
                            && event.type_.as_str() == Some("session.deleted.2")
                    }) {
                        sent.try_send(()).unwrap();
                    }
                    true
                });
                let mut abandoned = Client::open(f.server.address(), &[]).await.unwrap();
                abandoned
                    .send(
                        REMOVE,
                        session_scope(PARENT),
                        request(PARENT, "lost-ack", &frozen, false).encode_to_vec(),
                    )
                    .await;
                committed.recv().await.unwrap();
                drop(abandoned);
                f.assert_removed(REMOVED_CHILD).await;
                assert!(
                    f.core
                        .sessions
                        .change(&id(REFUSED_CHILD), lifecycle::Change::Unpin)
                        .await
                        .unwrap()
                );
                assert_eq!(f.task(KEPT).revision, 2);
                return;
            }
            assert!(f.core.execution.active().is_empty());
            f.assert_removed(REMOVED_CHILD).await;
            let rows = preview(&mut f.client).await;
            assert_eq!(rows.len(), 2);
            assert_eq!(displayed(&rows[REFUSED_CHILD], None), frozen[0]);
            assert_eq!(displayed(&rows[KEPT], None), unconfirmed[0]);
            let before = f.session(PARENT);
            let history = f.core.sessions.transcript(&id(PARENT)).unwrap();
            assert!(!history.is_empty());
            for receipt_only in [true, false] {
                check(
                    &confirm(&mut f.client, "lost-ack", &frozen, receipt_only).await,
                    true,
                    &[refused("pinned"), REMOVED],
                );
                conflict(&mut f.client, OTHER, "lost-ack", &frozen, receipt_only).await;
                for changed in [
                    vec![frozen[1].clone(), frozen[0].clone()],
                    vec![frozen[0].clone()],
                    vec![unconfirmed[0].clone(), frozen[1].clone()],
                    vec![frozen[0].clone(), target(REMOVED_CHILD, 3, 1)],
                    vec![frozen[0].clone(), target(REMOVED_CHILD, 2, 2)],
                ] {
                    conflict(&mut f.client, PARENT, "lost-ack", &changed, receipt_only).await;
                }
            }
            conflict(&mut f.client, PARENT, "missing-ack", &unconfirmed, true).await;
            assert_eq!(preview(&mut f.client).await, rows);
            assert_eq!(f.session(PARENT), before);
            assert_eq!(f.core.sessions.transcript(&id(PARENT)).unwrap(), history);
            for (command, revision, run, expected) in [
                ("wrong-revision", 3, 1, refused("notChild")),
                ("wrong-run", 2, 2, refused("notChild")),
                ("exact", 2, 1, ALREADY),
            ] {
                let one = [target(REMOVED_CHILD, revision, run)];
                check(
                    &confirm(&mut f.client, command, &one, false).await,
                    false,
                    &[expected],
                );
            }
            let wrong_parent: v5::SessionSubagentRemoveFinishedResult = ask(
                &mut f.client,
                REMOVE,
                session_scope(OTHER),
                request(OTHER, "other-owner", &frozen[1..], false),
            )
            .await;
            check(&wrong_parent.data, false, &[refused("notChild")]);
            assert_eq!(f.session(PARENT), before);
            check(
                &confirm(&mut f.client, "missing-ack", &unconfirmed, false).await,
                false,
                &[REMOVED],
            );
            f.assert_removed(KEPT).await;
            assert_eq!(f.task(REFUSED_CHILD).revision, 2);
            assert!(f.core.execution.active().is_empty());
        },
    );
}

#[test]
fn active_lost_and_retained_states_survive_preview_and_explicit_confirmation() {
    isolated(
        "active_lost_and_retained_states_survive_preview_and_explicit_confirmation",
        false,
        async |f, _| {
            let states = [
                ("ses_starting", State::Starting, "active"),
                ("ses_running", State::Running, "active"),
                ("ses_waiting", State::Waiting, "active"),
                ("ses_paused", State::Paused, "active"),
                ("ses_supervising", State::Supervising, "active"),
                ("ses_cancelling", State::Cancelling, "active"),
                ("ses_lost", State::Lost, "lost"),
            ];
            for (child, state, _) in states.iter().rev() {
                f.child(PARENT, child, state.clone()).await;
            }
            assert_eq!(
                f.core
                    .orchestration
                    .dispatch_restart_losses(&id(PARENT))
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(
                f.core
                    .orchestration
                    .dispatch_restart_losses(&id(PARENT))
                    .await
                    .unwrap(),
                0
            );
            let page: v5::SessionSubagentListResult = ask(
                &mut f.client,
                LIST,
                session_scope(PARENT),
                list_request(None),
            )
            .await;
            assert_eq!(
                page.data.summary,
                v5::SessionOrchestrationSummary {
                    total: 7,
                    active: 6,
                    running: 1,
                    waiting: 1,
                    paused: Some(1),
                    failed: Some(0),
                }
            );
            let rows = preview(&mut f.client).await;
            let targets = states
                .each_ref()
                .map(|(child, _, reason)| displayed(&rows[*child], Some(reason)));
            assert!(rows["ses_waiting"].question.is_some());
            assert_eq!(targets[0].revision, 0);
            let original = states.each_ref().map(|(child, _, _)| f.task(child));
            let expected = states.each_ref().map(|(_, _, reason)| refused(reason));
            check(
                &confirm(&mut f.client, "not-settled", &targets, false).await,
                false,
                &expected,
            );
            assert_eq!(preview(&mut f.client).await, rows);
            assert_eq!(
                states.each_ref().map(|(child, _, _)| f.task(child)),
                original
            );
            assert!(f.core.execution.active().is_empty());
            assert!(f.started.is_empty());
            assert_eq!(f.core.sessions.pending_list(&id(PARENT)).unwrap().len(), 1);
        },
    );
}

#[test]
fn terminal_notification_identity_conflict_is_quarantined_not_delivered() {
    isolated(
        "terminal_notification_identity_conflict_is_quarantined_not_delivered",
        false,
        async |f, _| {
            const BLOCKED: &str = "ses_conflict";
            const NEIGHBOR: &str = "ses_delivered";
            f.child(PARENT, BLOCKED, State::Completed).await;
            let task = f.task(BLOCKED);
            let input_id = f.terminal_input(BLOCKED);
            let occupied = f.core.sessions.admit_input(pending::Request {
                id: input_id.clone(),
                session_id: id(PARENT),
                input: session_pending::Message::decode(&parse_json(
                    r#"{"type":"user","data":{"text":"unrelated parent input"},"delivery":"queue"}"#,
                ).unwrap()).unwrap(),
                event_id: event::Id::new("evt_conflicting_parent_input").unwrap(),
                created: now(),
            }).await.unwrap().pending;
            let shown = displayed(&preview(&mut f.client).await[BLOCKED], Some("notification"));
            f.core.orchestration.dispatch_notifications().await.unwrap();
            let (release, writer) = f.hold_writer(|_| Ok(())).await;
            let retry = exec::timeout(
                Duration::from_secs(5),
                f.core.orchestration.dispatch_notifications(),
            )
            .await;
            release.send(()).unwrap();
            writer.await.unwrap();
            assert_eq!(
                retry
                    .expect("a quarantine must not retry admission")
                    .unwrap(),
                0
            );
            assert!(f.started.is_empty());
            assert!(f.core.execution.active().is_empty());
            assert_eq!(
                f.core.sessions.pending_list(&id(PARENT)).unwrap(),
                std::slice::from_ref(&occupied)
            );
            f.delivered(&[NEIGHBOR]).await;
            let rows = preview(&mut f.client).await;
            let neighbor = displayed(&rows[NEIGHBOR], None);
            let result = confirm(
                &mut f.client,
                "notification-conflict",
                &[shown.clone(), neighbor],
                false,
            )
            .await;
            assert_eq!(displayed(&rows[BLOCKED], Some("notification")), shown);
            check(&result, false, &[refused("notification"), REMOVED]);
            f.assert_removed(NEIGHBOR).await;
            assert_eq!(f.task(BLOCKED), task);
            assert_eq!(f.core.sessions.pending(&input_id).unwrap(), Some(occupied));
            assert_eq!(
                f.core.orchestration.dispatch_notifications().await.unwrap(),
                0
            );
            assert_eq!(
                displayed(&preview(&mut f.client).await[BLOCKED], Some("notification")),
                shown
            );
        },
    );
}

#[test]
fn dots_admission_after_preview_vetoes_the_same_revision_until_settlement() {
    isolated(
        "dots_admission_after_preview_vetoes_the_same_revision_until_settlement",
        false,
        async |f, _| {
            const CHILD: &str = "ses_dots_target";
            f.delivered(&[CHILD, "ses_dots_control"]).await;
            let rows = preview(&mut f.client).await;
            let selection = [
                displayed(&rows[CHILD], None),
                displayed(&rows["ses_dots_control"], None),
            ];
            let sessions = &f.core.sessions;
            let invocation = sessions
                .admit_external_invocation(resources::ExternalInvocation {
                    id: "e".repeat(64).into(),
                    source: Document::new(
                        tool_invocation::Source::External(tool_invocation::ExternalSource {
                            invocation_id: "dots_after_preview".into(),
                        })
                        .encode(),
                    )
                    .unwrap(),
                    target_session_id: Some(CHILD.into()),
                    name: "read".into(),
                    request_digest: "4".repeat(64).into(),
                    state: "admitted".into(),
                    cancel_requested: 0,
                    nested: Document::new(parse_json("{}").unwrap()).unwrap(),
                    outcome: None,
                    time_created: 20,
                    time_updated: 20,
                })
                .await
                .unwrap();
            assert_eq!(invocation.state.as_str(), Some("admitted"));
            assert_eq!(
                displayed(&preview(&mut f.client).await[CHILD], Some("resource")),
                selection[0]
            );
            assert!(
                sessions
                    .dispatch_external_invocation(invocation.id.clone(), 21)
                    .await
                    .unwrap()
            );
            let result = confirm(&mut f.client, "dots-busy", &selection, false).await;
            check(&result, false, &[refused("resource"), REMOVED]);
            f.assert_removed("ses_dots_control").await;
            let current = sessions
                .external_invocation(&invocation.id)
                .unwrap()
                .unwrap();
            assert_eq!(current.state.as_str(), Some("dispatched"));
            assert_eq!(current.cancel_requested, 0);
            assert_eq!(f.task(CHILD).revision as u64, selection[0].revision);
            let outcome = Document::new(
                parse_json(r#"{"type":"completed","output":{"structured":null,"content":[]}}"#)
                    .unwrap(),
            )
            .unwrap();
            let settled = sessions
                .settle_external_invocation(
                    invocation.id.clone(),
                    "completed".into(),
                    Some(outcome),
                    22,
                )
                .await
                .unwrap();
            assert_eq!(settled.state.as_str(), Some("completed"));
            let after = displayed(&preview(&mut f.client).await[CHILD], None);
            assert_eq!(after, selection[0]);
            check(
                &confirm(&mut f.client, "dots-busy", &selection, false).await,
                true,
                &[refused("resource"), REMOVED],
            );
            assert_eq!(f.task(CHILD).revision as u64, after.revision);
            check(
                &confirm(&mut f.client, "dots-settled", &[after], false).await,
                false,
                &[REMOVED],
            );
            f.assert_removed(CHILD).await;
            assert_eq!(
                sessions
                    .admit_external_invocation(invocation.clone())
                    .await
                    .unwrap(),
                settled
            );
            assert!(
                !sessions
                    .dispatch_external_invocation(invocation.id.clone(), 23)
                    .await
                    .unwrap()
            );
            let fresh = resources::ExternalInvocation {
                id: "f".repeat(64).into(),
                source: Document::new(
                    tool_invocation::Source::External(tool_invocation::ExternalSource {
                        invocation_id: "dots_after_deletion".into(),
                    })
                    .encode(),
                )
                .unwrap(),
                time_created: 24,
                time_updated: 24,
                ..invocation
            };
            let fresh_id = fresh.id.clone();
            assert!(sessions.external_invocation(&fresh_id).unwrap().is_none());
            let error = sessions.admit_external_invocation(fresh).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    store::Error::Rejected(_)
                        | store::Error::Domain {
                            kind: "aggregate_deleted" | "not_found",
                            ..
                        }
                ),
                "{error:?}"
            );
            assert!(sessions.external_invocation(&fresh_id).unwrap().is_none());
            assert_eq!(
                f.store
                    .snapshot()
                    .unwrap()
                    .scan::<resources::ExternalInvocationTable>(Unbounded, Unbounded, 2)
                    .unwrap(),
                [settled]
            );
            f.assert_removed(CHILD).await;
        },
    );
}

#[cfg(unix)]
#[test]
fn concurrent_pty_creation_protects_only_its_owner_until_terminal_removal() {
    pty_race(
        "concurrent_pty_creation_protects_only_its_owner_until_terminal_removal",
        false,
    );
}

#[cfg(unix)]
#[test]
fn queued_retirement_blocks_pty_creation_before_native_launch() {
    pty_race(
        "queued_retirement_blocks_pty_creation_before_native_launch",
        true,
    );
}

#[cfg(unix)]
fn pty_race(name: &str, removal_first: bool) {
    use support::wire::{location_scope, query};
    use ycoding_core::{
        platform::{
            filesystem, git,
            process::{GroupSystem, KillSignal, Members, NativeGroupSystem},
            project_copy, pty, shell,
        },
        resources::config::{Configuration, LoadOptions, Roots},
        session::orchestration::retirement::ResourceOwners,
    };
    use ycoding_runtime::PlatformServices;

    #[derive(Debug)]
    struct AtBirth {
        spawned: async_channel::Sender<u32>,
        release: async_channel::Receiver<()>,
    }

    impl GroupSystem for AtBirth {
        fn read(&self, pid: u32, grouped: bool) -> Members<'_> {
            Box::pin(async move {
                let members = NativeGroupSystem.read(pid, grouped).await?;
                if !grouped {
                    self.spawned.try_send(pid).unwrap();
                    self.release.recv().await.unwrap();
                }
                Ok(members)
            })
        }

        fn signal(&self, target: i32, signal: KillSignal) -> std::io::Result<()> {
            NativeGroupSystem.signal(target, signal)
        }
    }

    isolated(name, false, async |f, _| {
        const OWNER: &str = "ses_pty_owner";
        const OTHER_CHILD: &str = "ses_pty_control";
        f.delivered(&[OWNER, OTHER_CHILD]).await;
        let owners = ResourceOwners::default();
        let (spawned, entered) = async_channel::bounded(1);
        let (release, gate) = async_channel::bounded(1);
        let directory = env::current_dir().unwrap();
        let path = directory.to_str().unwrap();
        let mut core = f.core.clone();
        let terminal = Arc::new(
            pty::Pty::new(directory.clone())
                .with_process_system(Arc::new(AtBirth {
                    spawned,
                    release: gate,
                }))
                .with_resource_owners(owners.clone()),
        );
        let probe = owners.clone();
        core.orchestration
            .bind_retirement_resources(move |owner| probe.held(owner.as_lossless()));
        let roots = Roots::development(directory.parent().unwrap()).unwrap();
        let shell = Arc::new(
            shell::Shell::new(&roots, directory.clone(), "prj_one", f.store.client())
                .await
                .unwrap(),
        );
        let git = Arc::new(git::Service::new(16 * 1024 * 1024));
        let platform = Arc::new(PlatformServices {
            shell: shell.clone(),
            pty: terminal.clone(),
            tickets: Default::default(),
            config: Arc::new(
                Configuration::load(LoadOptions {
                    directory: directory.clone(),
                    roots,
                    project: false,
                    file: None,
                    content: Some("{}".into()),
                    env: Default::default(),
                })
                .unwrap(),
            ),
            filesystem: Arc::new(filesystem::Location::new(&directory).unwrap()),
            search: Arc::new(
                filesystem::search::Service::deferred(
                    &directory,
                    Arc::new(|| Ok(filesystem::search::Backend::Fff)),
                )
                .unwrap(),
            ),
            copies: Arc::new(
                project_copy::Copies::new(
                    &directory,
                    git.clone(),
                    f.store.client(),
                    core.publisher.clone(),
                )
                .unwrap(),
            ),
            git,
        });
        let expected = core.sessions.get(&id(OWNER)).unwrap().unwrap().location;
        core.platform = Some(Arc::new(move |location| {
            assert_eq!(location, &expected);
            Ok(platform.clone())
        }));
        let mut services = support::services(LocalAuth::disabled(), false);
        services.core = Some(core);
        let (observed, invoked) = async_channel::unbounded();
        let mut dispatcher = standard().unwrap();
        let op = support::operation("pty.create").operation_id;
        dispatcher.observe_local_invocations(move |request| {
            if request.operation_id == op {
                observed.try_send(request.request_id.clone()).unwrap();
            }
        });
        let server = start(services, dispatcher).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let initial = preview(&mut f.client).await;
        let selected = [OWNER, OTHER_CHILD].map(|child| displayed(&initial[child], None));
        let create = v5::PtyCreateRequest {
            query: query(path, None),
            payload: v5::PtyCreateRequestPayload {
                session_id: text(OWNER),
                command: Some(text("/bin/cat")),
                max_runtime_seconds: Some(30),
                ..Default::default()
            },
        };
        if removal_first {
            let (unlock, writer) = f.hold_writer(|_| Ok(())).await;
            let removal = f.queue_removal("pty-removal-first", &selected[..1]).await;
            assert!(f.core.sessions.get(&id(OWNER)).unwrap().is_some());
            release.try_send(()).unwrap();
            let attempt = client
                .send("pty.create", location_scope(path), create.encode_to_vec())
                .await;
            assert_eq!(
                exec::timeout(Duration::from_secs(5), invoked.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                attempt
            );
            let premature = exec::timeout(Duration::from_secs(1), client.settle(&attempt)).await;
            let launched = !entered.is_empty();
            unlock.send(()).unwrap();
            writer.await.unwrap();
            let removed: v5::SessionSubagentRemoveFinishedResult =
                success(f.client.settle(&removal).await);
            let waited = premature.is_err();
            let response = match premature {
                Ok(outcome) => outcome,
                Err(_) => client.settle(&attempt).await,
            };
            let registered = terminal.list(&id(OWNER)).unwrap();
            drop(client);
            server.shutdown().await.unwrap();
            terminal.shutdown().await.unwrap();
            shell.shutdown().await.unwrap();
            assert!(
                !launched && entered.is_empty(),
                "a native PTY was launched for a retiring Session"
            );
            assert!(
                waited,
                "creation must wait for the queued retirement to settle"
            );
            assert!(registered.is_empty());
            assert!(!owners.held(id(OWNER).as_lossless()));
            check(&removed.data, false, &[REMOVED]);
            assert_eq!(removed.data.results[0].child_id, text(OWNER));
            let rejection = support::rejected(response);
            assert_eq!(rejection.type_name, v5::SessionNotFoundError::full_name());
            assert_eq!(
                v5::SessionNotFoundError::decode(rejection.payload.as_slice())
                    .unwrap()
                    .session_id,
                text(OWNER)
            );
            f.assert_removed(OWNER).await;
            let after = preview(&mut f.client).await;
            assert_eq!(displayed(&after[OTHER_CHILD], None), selected[1]);
            return;
        }
        let sent = client
            .send("pty.create", location_scope(path), create.encode_to_vec())
            .await;
        let pid = exec::timeout(Duration::from_secs(15), entered.recv())
            .await
            .expect("PTY creation did not reach native registration")
            .unwrap();
        assert_eq!(invoked.recv().await.unwrap(), sent);
        assert!(owners.held(id(OWNER).as_lossless()));
        assert!(!owners.held(id(OTHER_CHILD).as_lossless()));
        let creating = terminal.list(&id(OWNER)).unwrap();
        let concurrent = preview(&mut f.client).await;
        let outcome = confirm(&mut f.client, "pty-starting", &selected, false).await;
        release.send(()).await.unwrap();
        let created: v5::PtyCreateResult = success(client.settle(&sent).await);
        assert!(creating.is_empty());
        assert_eq!(created.data.pid, u64::from(pid));
        assert_eq!(created.data.session_id, text(OWNER));
        assert_eq!(created.data.status, v5::PtyStatus::Running as i32);
        assert_eq!(displayed(&concurrent[OWNER], Some("resource")), selected[0]);
        assert_eq!(displayed(&concurrent[OTHER_CHILD], None), selected[1]);
        check(&outcome, false, &[refused("resource"), REMOVED]);
        f.assert_removed(OTHER_CHILD).await;
        let owner = &selected[..1];
        assert_eq!(
            displayed(&preview(&mut f.client).await[OWNER], Some("resource")),
            selected[0]
        );
        check(
            &confirm(&mut f.client, "pty-live", owner, false).await,
            false,
            &[refused("resource")],
        );
        let owned = v5::PtyOwnedLocationQuery {
            location: Some(v5::PtyOwnedLocationQueryLocation {
                directory: Some(text(path)),
                workspace: None,
            }),
            session_id: text(OWNER),
        };
        let live: v5::PtyListResult = ask(
            &mut client,
            "pty.list",
            location_scope(path),
            v5::PtyListRequest {
                query: owned.clone(),
            },
        )
        .await;
        assert_eq!(
            live.data.items.as_slice(),
            std::slice::from_ref(&created.data)
        );
        let _: v5::PtyRemoveResult = ask(
            &mut client,
            "pty.remove",
            location_scope(path),
            v5::PtyRemoveRequest {
                params: v5::PtyRemoveRequestParams {
                    pty_id: created.data.id,
                },
                query: owned,
            },
        )
        .await;
        assert!(terminal.list(&id(OWNER)).unwrap().is_empty());
        assert_eq!(
            displayed(&preview(&mut f.client).await[OWNER], None),
            selected[0]
        );
        check(
            &confirm(&mut f.client, "pty-starting", &selected, true).await,
            true,
            &[refused("resource"), REMOVED],
        );
        check(
            &confirm(&mut f.client, "pty-closed", owner, false).await,
            false,
            &[REMOVED],
        );
        f.assert_removed(OWNER).await;
        let _: v5::SessionNotFoundError =
            refuse(&mut client, "pty.create", location_scope(path), create).await;
        assert!(entered.is_empty());
        assert!(terminal.list(&id(OWNER)).unwrap().is_empty());
        drop(client);
        server.shutdown().await.unwrap();
        terminal.shutdown().await.unwrap();
        shell.shutdown().await.unwrap();
    });
}
