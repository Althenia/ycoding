use super::{Window, owner_key};
use crate::{
    harness::{Engine, Ledger},
    job,
    platform::{git, shell::Shell},
    resources::memory,
    session::{
        autonomy::{self, verification::field},
        completion::{Active, Completion, Page, Receipt},
        execution, harness_events, harness_reflector, helper_generation, history,
        instruction_assembly, key, pending, projector,
        recall::{self, replay::telemetry_exposure::Workspace},
        reply, revert,
        run_coordinator::Outcome,
        runner::{
            ActiveHarnessRun, Clock, Local, WallClock,
            harness_hooks::{
                Hooks,
                telemetry_exposure::{local, step},
            },
            messages,
            publisher::{Invocations, Publisher},
        },
        snapshot::GitSnapshots,
        usage::AttemptUsage,
        usage_attribution,
    },
    telemetry,
    tools::{
        builtin::{
            filesystem::Paths,
            session_control::SessionControl,
            shell::{AUTO_BACKGROUND, JobShells, ShellTool},
            task_complete::TaskComplete,
        },
        context::{Context, policy::LeafPolicy},
        materialization::Materialization,
        policy::Effect,
        registry::{Options, Registration},
    },
    usage_dashboard, usage_view,
};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use ycoding_ai::llm;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, ObjectEncoder, feature_value, parse_json,
    session,
    session_delivery::Delivery,
    session_message as msg, session_pending, stringify_json,
    telemetry::{ConsentInput, NoticeVersion},
    tool_invocation, usage_anchor, usage_dashboard as dashboard,
};
use ycoding_store::{
    resources::{self, VERIFIED_WINDOW},
    session::MessageTable,
};

mod reports {
    use crate as ycoding_core;
    include!("../../../../tests/report_support/mod.rs");
}
mod prepared {
    use crate as ycoding_core;
    include!("../../../../tests/report_support/prepared.rs");
}

const CHECK: &str = "bun test --cwd ../shared ./test/usage-features.test.ts";
const SECOND: &str = "bun test --cwd ../shared ./test/meeting.test.ts";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Usage,
    Meeting,
    Incomplete,
    NoHistory,
    SearchOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reuse {
    Direct,
    Returned,
    Omitted,
    Replaced,
    MissThenHit,
}

struct Exercise {
    local: Local,
    completion: Completion,
    shell: Arc<Shell>,
    jobs: job::Jobs,
    ledger: Arc<Ledger>,
    _registration: Registration,
    workspace: Workspace,
}

struct Run {
    input: msg::Id,
    reply: msg::Id,
    history_bytes: u64,
}

impl Exercise {
    async fn new(collect: bool) -> Self {
        let workspace = Workspace::new().await;
        if collect {
            Self::enable_collection(&workspace).await;
        }
        let jobs = job::Jobs::new();
        let runner = local(&workspace)
            .with_shell_jobs(jobs.clone())
            .with_recall(recall::Context {
                memory: workspace.recall.memory.clone(),
                permissions: workspace.recall.permissions.clone(),
                ranking: None,
            });
        let services = &runner.0.services;
        let roots = workspace.configuration.roots();
        let project = workspace.session.project_id.as_lossless().as_str().unwrap();
        let ledger = Arc::new(Ledger::new(
            roots
                .data
                .join("repositories")
                .join(project)
                .join("harness"),
        ));
        assert_eq!(ledger.usage_key(&roots.data), Some(project));
        let reflector = harness_reflector::Service::new(helper_generation::Dependencies {
            store: workspace.store.clone(),
            agents: services.agents.clone(),
            generate: Arc::new(local(&workspace)),
            memory: workspace.recall.memory.clone(),
            permissions: workspace.recall.permissions.clone(),
            feed: workspace.events.clone(),
            location: workspace.session.location.clone(),
        })
        .with_configuration(workspace.configuration.clone());
        let engine = Engine::new(
            ledger.clone(),
            Arc::new(reflector),
            Arc::new(harness_events::Emitter::spawn(
                workspace.store.clone(),
                services.clock.clone(),
            )),
        );
        assert_eq!(engine.import().await.unwrap(), 0);
        assert!(runner.install_harness(Hooks::new(engine)));
        let directory = workspace
            .session
            .location
            .directory
            .as_lossless()
            .to_utf8()
            .unwrap();
        let shell = Arc::new(
            Shell::new(
                roots,
                directory.clone().into(),
                project,
                workspace.store.client.clone(),
            )
            .await
            .unwrap(),
        );
        let policy = Arc::new(LeafPolicy {
            permissions: workspace.recall.permissions.clone(),
            guardrails: workspace.guardrails.clone(),
        });
        let store = workspace.store.clone();
        let notices = JobShells::new(
            jobs.clone(),
            Arc::new(move |id, input| {
                let store = store.clone();
                Box::pin(async move {
                    let event_id = projector::random_event_id().map_err(std::io::Error::other)?;
                    store
                        .admit_input(pending::Request {
                            id: msg::Id::from_event(&event_id),
                            session_id: id,
                            input,
                            event_id,
                            created: WallClock.now(),
                        })
                        .await
                        .map(drop)
                        .map_err(std::io::Error::other)
                })
            }),
        );
        let shell_tool = ShellTool {
            shell: shell.clone(),
            configuration: workspace.configuration.clone(),
            policy: policy.clone(),
            paths: Arc::new(Paths {
                directory: directory.into(),
                data: roots.data.clone(),
                git: Arc::new(git::Service::new(64 * 1024)),
            }),
            jobs: Arc::new(notices),
            auto_background: AUTO_BACKGROUND,
        };
        let registration = services
            .tools
            .register(
                vec![
                    (
                        "session_control".into(),
                        Arc::new(SessionControl {
                            sessions: workspace.store.clone(),
                            policy,
                        }),
                    ),
                    ("shell".into(), Arc::new(shell_tool)),
                    ("task_complete".into(), Arc::new(TaskComplete)),
                ],
                Options::direct(),
            )
            .unwrap();
        Self {
            local: runner,
            completion: Completion::new(workspace.store.clone(), jobs.clone()),
            shell,
            jobs,
            ledger,
            _registration: registration,
            workspace,
        }
    }

    async fn enable_collection(workspace: &Workspace) {
        let telemetry = telemetry::Service::new(
            workspace.store.client.clone(),
            Arc::new(crate::session::retention::Settings::default),
        );
        assert!(telemetry.consent().unwrap().consent.is_none());
        let state = telemetry
            .set_consent(ConsentInput {
                enabled: true,
                notice_version: NoticeVersion,
            })
            .await
            .unwrap();
        assert!(state.enabled);
        assert_eq!(telemetry.consent().unwrap().consent, Some(state));
    }

    async fn repository(&self) -> memory::State {
        let memory = self.workspace.recall.memory.clone();
        crate::exec::spawn_blocking(move || memory.status(memory::Scope::Repository).unwrap())
            .await
            .unwrap()
    }

    async fn other_root(&self, denied: bool) -> session::Info {
        let session = &self.workspace.session;
        let now = WallClock.now();
        let id = if denied {
            "ses_denied_checks"
        } else {
            "ses_independent_checks"
        };
        let ceiling = denied.then(|| {
            parse_json(r#"[{"action":"memory_read","resource":"*","effect":"deny"}]"#).unwrap()
        });
        let other = self
            .workspace
            .store
            .create(ycoding_store::session::NewEvent {
                id: projector::random_event_id().unwrap().into_lossless(),
                aggregate_id: id.into(),
                created: now,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", id)
                    .field("projectID", &session.project_id)
                    .field("location", &session.location)
                    .field("scope", &session.scope)
                    .field("agent", session.agent.as_ref().unwrap())
                    .field("title", &session.title)
                    .field("created", &(now as f64))
                    .optional("permissionCeiling", &ceiling)
                    .finish(),
            })
            .await
            .unwrap();
        assert_ne!(other.id, session.id);
        assert!(other.parent_id.is_none() && other.fork.is_none() && other.origin.is_none());
        assert_eq!(other.location, session.location);
        assert_eq!(other.project_id, session.project_id);
        assert_eq!(other.agent, session.agent);
        assert_eq!(other.scope, session::Scope::Bound);
        let repository = self.repository().await;
        assert!(repository.enabled);
        let resource = repository.root.to_str().unwrap().into();
        for (owner, expected) in [
            (session, Effect::Allow),
            (&other, if denied { Effect::Deny } else { Effect::Allow }),
        ] {
            assert_eq!(
                self.workspace
                    .recall
                    .permissions
                    .evaluate_effective(
                        &owner.id,
                        owner.agent.as_ref(),
                        &"memory_read".into(),
                        &resource,
                    )
                    .unwrap(),
                expected
            );
        }
        other
    }

    fn staged(&self, session: &session::Info, run: &Run) -> Option<bool> {
        let pending = self.workspace.store.pipeline.checked.0.lock().unwrap();
        let work = pending.get(&session.id)?;
        assert_eq!(work.input, run.input);
        assert_eq!(work.final_message, run.reply);
        Some(work.record.verified)
    }

    fn window(&self) -> Option<Window> {
        let snapshot = self.workspace.store.client.snapshot().unwrap();
        let raw = resources::get_kv(&snapshot, &VERIFIED_WINDOW.into()).unwrap();
        let window = Window::read(&snapshot);
        assert_eq!(window.is_some(), raw.is_some(), "invalid durable Window");
        if let Some(raw) = raw {
            let data = stringify_json(raw.value());
            for private in [
                "bun test",
                "usage-features",
                "meeting.test",
                "(pass)",
                "msg_",
                "ses_",
                "evt_",
                self.workspace
                    .session
                    .location
                    .directory
                    .as_lossless()
                    .as_str()
                    .unwrap(),
            ] {
                assert!(
                    !data.contains(private),
                    "private evidence entered the Window"
                );
            }
        }
        window
    }

    async fn admit(&self, session: &session::Info, text: &str) -> msg::Id {
        let event_id = projector::random_event_id().unwrap();
        let id = msg::Id::from_event(&event_id);
        let mut metadata = JsonObject::new();
        metadata.insert("inputOrigin".into(), "direct".encode());
        let request = pending::Request {
            id: id.clone(),
            session_id: session.id.clone(),
            event_id,
            created: WallClock.now(),
            input: session_pending::Message::User(session_pending::UserMessage {
                data: session_pending::UserData {
                    text: text.into(),
                    files: None,
                    agents: None,
                    metadata: Some(metadata),
                },
                delivery: Delivery::Steer,
            }),
        };
        let store = &self.workspace.store;
        assert!(
            autonomy::Service::new(store.client.clone())
                .admit(store, request, None, autonomy::Origin::User)
                .await
                .unwrap()
                .fresh
        );
        id
    }

    async fn promoted(&self, session: &session::Info, start: i64) -> msg::User {
        let entries = self
            .local
            .read_session(&session.id, move |store, id| {
                Ok(history::entries_after(
                    &store.client.snapshot()?,
                    id,
                    Some(start),
                )?)
            })
            .await
            .unwrap();
        let [entry] = entries.as_slice() else {
            panic!("expected just the promoted check, without advice")
        };
        let msg::Info::User(user) = &entry.message else {
            panic!("missing promoted user")
        };
        user.clone()
    }

    async fn called(
        &self,
        publisher: &mut Publisher,
        name: &str,
        input: JsonValue,
    ) -> (llm::ToolCall, Context) {
        let call = llm::ToolCall {
            id: projector::random_event_id().unwrap().into_lossless(),
            name: name.into(),
            input,
            provider_executed: None,
            provider_metadata: None,
        };
        let call = publisher
            .push(llm::Event::ToolCall(call), WallClock.now())
            .await
            .unwrap()
            .unwrap();
        publisher.settle().await.unwrap();
        let id = publisher.session.as_lossless();
        let mut context = Context::new(
            id.as_str().unwrap(),
            self.workspace
                .session
                .agent
                .as_ref()
                .unwrap()
                .as_str()
                .unwrap(),
            publisher.assistant.as_lossless().as_str().unwrap(),
            call.id.as_str().unwrap(),
        )
        .unwrap();
        context.attribution = usage_attribution::entry(&self.workspace.store.client, id)
            .await
            .unwrap();
        (call, context)
    }

    async fn invoke(
        &self,
        publisher: &mut Publisher,
        tools: &Materialization,
        name: &str,
        input: JsonValue,
    ) -> llm::ToolOutput {
        let (call, mut context) = self.called(publisher, name, input).await;
        let nested = (name == "execute").then(|| {
            Arc::new(Invocations::new(
                publisher.store.clone(),
                publisher.session.clone(),
                publisher.assistant.clone(),
                call.id.clone(),
            ))
        });
        if let Some(sink) = nested.clone() {
            context.invocation_settled = Some(Arc::new(move |invocation| {
                let sink = sink.clone();
                Box::pin(async move {
                    sink.settle(invocation, WallClock.now())
                        .await
                        .map_err(|error| error.to_string())
                })
            }));
        }
        let settled = crate::exec::timeout(
            Duration::from_secs(45),
            tools.invoke(name, call.input, context),
        )
        .await
        .expect("local tool did not settle")
        .unwrap();
        assert_eq!(settled.error, None, "{name} did not execute");
        assert!(settled.output_paths.is_empty());
        let output = settled.output.unwrap();
        let result = nested.is_none().then(|| settled.result.to_json());
        let structured = match nested {
            Some(sink) => {
                let JsonValue::Object(fields) = &output.structured else {
                    panic!("missing execute receipt")
                };
                JsonValue::Object(sink.finish(fields.clone(), WallClock.now()).await.unwrap())
            }
            None => output.structured.clone(),
        };
        publisher
            .event(
                "session.tool.success",
                ObjectEncoder::new()
                    .field("callID", &call.id)
                    .field("executed", &false)
                    .field("structured", &structured)
                    .field("content", &output.content)
                    .optional("result", &result)
                    .finish(),
                WallClock.now(),
            )
            .await
            .unwrap();
        output
    }

    async fn finish_step(&self, publisher: &Publisher, finish: llm::FinishReason) -> Outcome {
        let fields = ObjectEncoder::new().field("finish", super::super::finish(finish));
        let result = publisher
            .event(
                "session.step.ended",
                AttemptUsage::missing().fields(fields).finish(),
                WallClock.now(),
            )
            .await;
        self.local.remove(&publisher.session);
        result
    }

    fn active(&self) -> Active {
        let runner = self.local.clone();
        Arc::new(move || {
            runner
                .0
                .harness_runs
                .lock()
                .unwrap()
                .keys()
                .cloned()
                .collect()
        })
    }

    async fn before_tools(
        &self,
        session: &session::Info,
        task: &str,
        reference: Option<&str>,
    ) -> (msg::Id, ActiveHarnessRun, Materialization, llm::Request) {
        let id = &session.id;
        let store = &self.workspace.store;
        let input = self.admit(session, task).await;
        assert!(execution::lifecycle(store, id, None).await.unwrap());
        let run = self.local.start_harness_run(id).unwrap();
        let start = history::latest_seq(&store.client.snapshot().unwrap(), id)
            .unwrap()
            .unwrap_or(-1);
        run.lock().await.after = Some(start);
        assert_eq!(store.promote_steers(id, WallClock.now()).await.unwrap(), 1);
        let agent = self
            .local
            .0
            .services
            .agents
            .snapshot()
            .resolve(session.agent.as_ref())
            .unwrap()
            .clone();
        let permissions = instruction_assembly::tool_permissions(
            &agent,
            &self.local.tool_ceiling(session).unwrap(),
        );
        let tools = self.local.0.services.tools.materialize(&permissions);
        let mut request = self.workspace.request();
        let model = ycoding_schema::model::Ref {
            id: request.model.id.clone(),
            provider_id: request.model.provider.clone(),
            variant: None,
            profile: None,
        };
        let user = self.promoted(session, start).await;
        assert_eq!(user.id, input);
        assert_eq!(user.text.as_str(), Some(task));
        for attempt in 1..=2 {
            let planned = super::admit(&self.local, session, &agent.id, &model, &user).await;
            assert_eq!(
                planned,
                reference.is_some(),
                "admission {attempt} before the first tool"
            );
            let current = run.lock().await;
            let bound = current.plan.as_ref().map(|plan| {
                assert_eq!(plan.input, input);
                plan.reference.as_str()
            });
            assert_eq!(bound, reference, "bound source on admission {attempt}");
        }
        assert_eq!(self.promoted(session, start).await, user);
        let mut expected = llm::Message::user(task);
        expected.id = Some(input.as_lossless().clone());
        expected.metadata = user.metadata.clone().map(JsonValue::Object);
        request.messages = messages::convert(
            &[msg::Info::User(user)],
            &self.local.0.services.attachments,
            &messages::Replay {
                model,
                metadata_key: request.model.route.provider_metadata_key.clone().unwrap(),
                accounts: Default::default(),
                states: Default::default(),
                cache_shared_context: false,
            },
            None,
        );
        assert_eq!(request.messages, [expected]);
        request.tools = tools.definitions.clone();
        (input, run, tools, request)
    }

    async fn exercise(
        &self,
        session: &session::Info,
        check: Check,
        reference: Option<&str>,
    ) -> Run {
        self.exercise_reuse(session, check, reference, Reuse::Direct)
            .await
    }

    async fn exercise_reuse(
        &self,
        session: &session::Info,
        check: Check,
        reference: Option<&str>,
        reuse: Reuse,
    ) -> Run {
        let id = &session.id;
        let store = &self.workspace.store;
        let (required, filename, tests) = match check {
            Check::Meeting => (SECOND, "meeting.test.ts", 6),
            _ => (CHECK, "usage-features.test.ts", 3),
        };
        let partial = check == Check::Incomplete;
        let task = if partial {
            format!("Run `{CHECK}` and `{SECOND}`")
        } else {
            format!("Run `{required}`")
        };
        let older = if reuse == Reuse::Replaced {
            let earlier = self.admit(session, &format!("Earlier check: {task}")).await;
            assert_eq!(store.promote_steers(id, WallClock.now()).await.unwrap(), 1);
            Some(earlier)
        } else {
            None
        };
        let (input, run, tools, request) = self.before_tools(session, &task, reference).await;
        let (_, mut output) = step(&self.local, session, &request).await;
        let (excerpt, history_bytes) = if check == Check::NoHistory {
            (task.clone(), 0)
        } else {
            let search = |term: &str| {
                ObjectEncoder::new()
                    .field("action", "history")
                    .field("search", term)
                    .finish()
            };
            let mut bytes = 0;
            if reuse == Reuse::MissThenHit {
                let absent = if check == Check::Meeting {
                    "usage-features.test.ts"
                } else {
                    "meeting.test.ts"
                };
                for lookup in ["scan", "reused"] {
                    let miss = self
                        .invoke(&mut output, &tools, "session_control", search(absent))
                        .await
                        .structured;
                    assert_eq!(field(&miss, "lookup"), Some(&lookup.encode()));
                    assert_eq!(field(&miss, "found"), Some(&false.encode()));
                    for key in ["messageID", "text", "before"] {
                        assert!(field(&miss, key).is_none());
                    }
                    bytes += stringify_json(&miss).len();
                }
            }
            let term = if older.is_some() {
                "Earlier check:"
            } else {
                filename
            };
            let first = self
                .invoke(&mut output, &tools, "session_control", search(term))
                .await
                .structured;
            assert_eq!(field(&first, "lookup"), Some(&"scan".encode()));
            let message = field(&first, "messageID").unwrap();
            assert_eq!(message, &older.as_ref().unwrap_or(&input).encode());
            let Some(JsonValue::String(excerpt)) = field(&first, "text") else {
                panic!("missing check instructions")
            };
            let mut excerpt = excerpt.to_utf8().unwrap();
            if older.is_some() {
                assert_eq!(excerpt, format!("Earlier check: {task}"));
            } else {
                assert_eq!(excerpt, task);
            }
            bytes += stringify_json(&first).len();
            if check != Check::SearchOnly && reuse != Reuse::MissThenHit {
                let detail = ObjectEncoder::new()
                    .field("action", "history")
                    .field("messageID", message)
                    .finish();
                let reused = if matches!(reuse, Reuse::Returned | Reuse::Omitted) {
                    let call = format!("await tools.session_control({})", stringify_json(&detail));
                    let code = if reuse == Reuse::Omitted {
                        format!("{call}; return 0")
                    } else {
                        format!("return {call}")
                    };
                    let outer = self
                        .invoke(
                            &mut output,
                            &tools,
                            "execute",
                            ObjectEncoder::new().field("code", code.as_str()).finish(),
                        )
                        .await;
                    assert!(field(&outer.structured, "error").is_none());
                    let Some(JsonValue::Array(calls)) = field(&outer.structured, "toolCalls")
                    else {
                        panic!("missing nested audit")
                    };
                    let [call] = calls.as_slice() else {
                        panic!("expected one covered detail")
                    };
                    let call = tool_invocation::Settled::decode(call).unwrap();
                    assert_eq!(call.name.as_str(), Some("session_control"));
                    assert_eq!(call.status, tool_invocation::Status::Completed);
                    assert_eq!(call.input.as_ref(), Some(&detail));
                    let receipt = call.structured.unwrap();
                    let selected = outer.result().to_text();
                    if reuse == Reuse::Omitted {
                        assert_eq!(selected.as_str(), Some("0"));
                    } else {
                        assert_eq!(parse_json(selected.as_str().unwrap()).unwrap(), receipt);
                        bytes += selected.as_str().unwrap().len();
                    }
                    receipt
                } else {
                    let receipt = self
                        .invoke(&mut output, &tools, "session_control", detail)
                        .await
                        .structured;
                    bytes += stringify_json(&receipt).len();
                    receipt
                };
                assert_eq!(field(&reused, "lookup"), Some(&"reused".encode()));
                assert_eq!(field(&reused, "messageID"), Some(message));
                assert_eq!(field(&reused, "offset"), Some(&JsonValue::Number(0.0)));
                assert_eq!(
                    field(&reused, "total"),
                    Some(&JsonValue::Number(excerpt.len() as f64))
                );
                assert!(field(&reused, "next").is_none());
                assert!(field(&reused, "text").is_none());
            }
            let anchor = usage_anchor::Ref {
                session_id: id.clone(),
                input_id: input.clone(),
            };
            let agent = session.agent.as_ref().unwrap();
            if let Some(earlier) = older {
                let before = store
                    .history_progress(&anchor, agent)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!((before.scans, before.reuses, before.facts), (1, 1, 1));
                let replacement = format!("Earlier check: {task}.");
                let updated = replacement.encode();
                store
                    .client
                    .submit(move |tx| {
                        let mut row = tx
                            .get::<MessageTable>(&key(earlier.as_lossless()))?
                            .unwrap();
                        let JsonValue::Object(data) = &mut row.data else {
                            panic!("missing earlier check")
                        };
                        data.insert("text".into(), updated);
                        MessageTable::put(tx, &row)
                    })
                    .unwrap()
                    .await
                    .unwrap();
                assert_eq!(store.history_progress(&anchor, agent).await.unwrap(), None);
                let fresh = self
                    .invoke(&mut output, &tools, "session_control", search(term))
                    .await
                    .structured;
                assert_eq!(field(&fresh, "lookup"), Some(&"scan".encode()));
                assert_eq!(field(&fresh, "messageID"), Some(message));
                assert_eq!(field(&fresh, "text"), Some(&replacement.encode()));
                bytes += stringify_json(&fresh).len();
                excerpt = replacement;
            }
            if reuse != Reuse::Direct {
                let observed = store
                    .history_progress(&anchor, agent)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(observed.omitted, u32::from(reuse == Reuse::Omitted));
                assert_eq!(observed.revalidations, u32::from(reuse == Reuse::Replaced));
                assert_eq!(observed.bytes, bytes as u64);
            }
            (excerpt, bytes as u64)
        };
        let command = excerpt.split('`').nth(1).unwrap();
        assert_eq!(command, required);
        let shell = self
            .invoke(
                &mut output,
                &tools,
                "shell",
                ObjectEncoder::new()
                    .field("command", command)
                    .field("timeout", &30_000.0)
                    .finish(),
            )
            .await;
        assert_eq!(
            field(&shell.structured, "exit"),
            Some(&JsonValue::Number(0.0)),
            "Bun did not pass; check the local sandbox, Bun and frozen shared dependencies"
        );
        assert_eq!(
            field(&shell.structured, "truncated"),
            Some(&JsonValue::Bool(false))
        );
        let ycoding_schema::llm::ToolContent::Text(body) = &shell.content[0] else {
            panic!("missing command log")
        };
        let log = body.text.as_str().unwrap();
        assert!(log.contains(&format!("{filename}:")));
        let passed = format!("{tests} pass");
        assert!(log.lines().any(|line| line.trim() == passed));
        assert!(log.lines().any(|line| line.trim() == "0 fail"));
        let totals = format!("Ran {tests} tests across 1 file.");
        let summary = log.lines().find(|l| l.starts_with(&totals)).unwrap();
        let jobs = self.jobs.list();
        let job = jobs.last().unwrap();
        assert_eq!(job.title.as_deref(), Some(required));
        assert_eq!(
            job.metadata.as_ref().unwrap()["sessionID"].as_str(),
            id.as_lossless().as_str()
        );
        let settled = self.jobs.wait(&job.id, Some(Duration::from_secs(5))).await;
        assert!(!settled.timed_out);
        assert_eq!(settled.info.unwrap().status, job::Status::Completed);
        assert!(self.jobs.outstanding_sessions().is_empty());
        self.finish_step(&output, llm::FinishReason::ToolCalls)
            .await
            .unwrap();
        let (_, mut declaration) = step(&self.local, session, &request).await;
        let complete = self
            .invoke(
                &mut declaration,
                &tools,
                "task_complete",
                JsonValue::Object(JsonObject::new()),
            )
            .await;
        assert_eq!(
            field(&complete.structured, "recorded"),
            Some(&JsonValue::Bool(true))
        );
        self.finish_step(&declaration, llm::FinishReason::ToolCalls)
            .await
            .unwrap();
        let (_, mut answer) = step(&self.local, session, &request).await;
        let block = llm::BlockEvent {
            id: answer.assistant.as_lossless().clone(),
            provider_metadata: None,
        };
        let text = if partial {
            format!("{summary} I did not run the second check.")
        } else {
            summary.to_owned()
        };
        for event in [
            llm::Event::TextStart(block.clone()),
            llm::Event::TextDelta(llm::DeltaEvent {
                id: block.id.clone(),
                text: text.into(),
                provider_metadata: None,
            }),
            llm::Event::TextEnd(block),
        ] {
            answer.push(event, WallClock.now()).await.unwrap();
        }
        let outcome = self.finish_step(&answer, llm::FinishReason::Stop).await;
        self.local
            .finish_harness_run(id, &run, &outcome)
            .await
            .unwrap();
        assert!(
            self.completion
                .commit(id, self.active())
                .await
                .unwrap()
                .is_none(),
            "terminal execution missing"
        );
        assert!(
            execution::lifecycle(store, id, Some(execution::terminal(&outcome)))
                .await
                .unwrap()
        );
        outcome.unwrap();
        Run {
            input,
            reply: answer.assistant,
            history_bytes,
        }
    }

    async fn commit(&self, session: &session::Info, run: &Run) -> Receipt {
        let id = &session.id;
        let receipt = self
            .completion
            .commit(id, self.active())
            .await
            .unwrap()
            .expect("missing completion");
        assert_eq!(receipt.input_id, run.input);
        assert_eq!(receipt.assistant_message_id, run.reply);
        assert_eq!(receipt.session_id, *id);
        assert_eq!(self.staged(session, run), None);
        assert!(
            self.completion
                .commit(id, self.active())
                .await
                .unwrap()
                .is_none()
        );
        assert!(self.local.remove_harness_run(id).is_some());
        let latest = self
            .completion
            .latest(Page {
                after: None,
                limit: 10,
            })
            .unwrap();
        assert_eq!(
            latest
                .data
                .iter()
                .filter(|item| item.session_id == *id)
                .collect::<Vec<_>>(),
            [&receipt]
        );
        receipt
    }

    async fn shutdown(self) {
        self.local.shutdown().await;
        self.shell.shutdown().await.unwrap();
        self.jobs.shutdown().await.unwrap();
    }
}

async fn published(views: &usage_view::Service, exercise: &Exercise) -> feature_value::Report {
    let client = exercise.workspace.store.client.clone();
    let views = views.clone();
    crate::exec::spawn_blocking(move || {
        prepared::publish(&client, &views);
        let service = usage_dashboard::Service::new(
            views.clone(),
            crate::generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
            Arc::new(|| (WallClock.now(), WallClock.nanos())),
        );
        let input = dashboard::Input::decode(&parse_json("{}").unwrap()).unwrap();
        let info = service.read(dashboard::Quota::Preparing, &input);
        assert_eq!(dashboard::Info::decode(&info.encode()).unwrap(), info);
        let dashboard::Info::Ready(data) = info else {
            panic!("dashboard did not prepare")
        };
        let report = data.features.expect("no feature report");
        assert_eq!(report.revision, data.revision);
        assert_eq!(report.as_of, data.as_of);
        assert_eq!(views.features(&data.revision).as_ref(), Some(&report));
        report
    })
    .await
    .unwrap()
}

fn checked(report: &feature_value::Report) -> Option<&feature_value::Row> {
    let mut rows = report
        .rows
        .iter()
        .filter(|row| row.id.as_str() == Some("learning.verified"));
    let row = rows.next();
    assert!(rows.next().is_none(), "duplicate verified outcome");
    row
}

#[compio::test]
#[ignore = "local integration: requires native shell setup and analytics"]
async fn usage_counts_real_direct_and_nested_session_control_actions_once() {
    let e = Exercise::new(true).await;
    let store = &e.workspace.store;
    let client = store.client.clone();
    let reports = crate::exec::spawn_blocking(move || reports::start(client))
        .await
        .unwrap();
    let session = &e.workspace.session;
    let views = usage_view::Service::new(store.clone(), None);
    views.track_harness(&e.workspace.configuration.roots().data, &e.ledger);
    let task = "Read the Session title and find cobalt-orchid-364 in my instructions.";
    let (input, run, tools, request) = e.before_tools(session, task, None).await;
    let (_, mut output) = step(&e.local, session, &request).await;
    let history = e
        .invoke(
            &mut output,
            &tools,
            "session_control",
            ObjectEncoder::new()
                .field("action", "history")
                .field("search", "cobalt-orchid-364")
                .finish(),
        )
        .await
        .structured;
    assert_eq!(field(&history, "messageID"), Some(&input.encode()));
    assert_eq!(field(&history, "text"), Some(&task.encode()));
    assert_eq!(field(&history, "lookup"), Some(&"scan".encode()));
    let code = format!(
        "await tools.session_control({{action:'get'}}); return await tools.session_control({{action:'history',messageID:{}}})",
        stringify_json(&input.encode()),
    );
    let audit = e
        .invoke(
            &mut output,
            &tools,
            "execute",
            ObjectEncoder::new().field("code", code.as_str()).finish(),
        )
        .await
        .structured;
    assert!(field(&audit, "error").is_none());
    let Some(JsonValue::Array(calls)) = field(&audit, "toolCalls") else {
        panic!("missing Code Mode audit")
    };
    let [get, reuse] = calls.as_slice() else {
        panic!("expected exactly two nested calls")
    };
    let get = tool_invocation::Settled::decode(get).unwrap();
    let reuse = tool_invocation::Settled::decode(reuse).unwrap();
    assert_ne!(get.id, reuse.id);
    for (call, action) in [(&get, "get"), (&reuse, "history")] {
        assert_eq!(call.name.as_str(), Some("session_control"));
        assert_eq!(call.status, tool_invocation::Status::Completed);
        assert_eq!(
            field(call.input.as_ref().unwrap(), "action"),
            Some(&action.encode())
        );
        assert_eq!(
            field(call.structured.as_ref().unwrap(), "sessionID"),
            Some(&session.id.encode())
        );
    }
    assert_eq!(
        field(get.structured.as_ref().unwrap(), "title"),
        Some(&session.title.encode())
    );
    assert_eq!(
        field(reuse.structured.as_ref().unwrap(), "lookup"),
        Some(&"reused".encode())
    );
    assert_eq!(
        field(reuse.structured.as_ref().unwrap(), "messageID"),
        Some(&input.encode())
    );

    let unavailable = ObjectEncoder::new()
        .field("action", "history")
        .field("messageID", &output.assistant)
        .finish();
    let (call, context) = e.called(&mut output, "session_control", unavailable).await;
    let pending = published(&views, &e).await;
    let failure = tools
        .invoke("session_control", call.input, context)
        .await
        .unwrap();
    assert!(failure.output.is_none() && failure.output_paths.is_empty());
    assert!(matches!(failure.result, llm::ToolResultValue::Error(_)));
    let error = failure.error.expect("current Step is not earlier history");
    assert_eq!(
        error.message.as_str(),
        Some("No earlier message with this ID can be read in this Session")
    );
    output
        .event(
            "session.tool.failed",
            ObjectEncoder::new()
                .field("callID", &call.id)
                .field("executed", &false)
                .field("error", &error)
                .finish(),
            WallClock.now(),
        )
        .await
        .unwrap();
    let outcome = e.finish_step(&output, llm::FinishReason::ToolCalls).await;
    e.local
        .finish_harness_run(&session.id, &run, &outcome)
        .await
        .unwrap();
    assert!(e.local.remove_harness_run(&session.id).is_some());
    assert!(
        execution::lifecycle(store, &session.id, Some(execution::terminal(&outcome)))
            .await
            .unwrap()
    );
    outcome.unwrap();
    assert!(
        e.completion
            .commit(&session.id, e.active())
            .await
            .unwrap()
            .is_none()
    );
    assert!(e.window().is_none());
    assert!(store.pipeline.checked.0.lock().unwrap().is_empty());
    let settled = published(&views, &e).await;
    assert_ne!(settled.revision, pending.revision);
    let service = usage_dashboard::Service::new(
        views.clone(),
        crate::generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
        Arc::new(|| (WallClock.now(), WallClock.nanos())),
    );
    let query = dashboard::Input::decode(&parse_json("{}").unwrap()).unwrap();
    let position = store.client.projection_position();
    for _ in 0..3 {
        let dashboard::Info::Ready(read) = service.read(dashboard::Quota::Preparing, &query) else {
            panic!("dashboard lost its prepared result")
        };
        assert_eq!(read.summary.logical.get(), 0);
        assert_eq!(read.summary.physical.get(), 0);
        assert_eq!(read.features.as_ref(), Some(&settled));
    }
    assert_eq!(store.client.projection_position(), position);
    assert!(
        !store
            .client
            .analytics()
            .unwrap()
            .presentations_pending()
            .unwrap()
    );
    drop((service, views));
    crate::exec::spawn_blocking(move || drop(reports))
        .await
        .unwrap();
    let check = |report: &feature_value::Report, id: &str, total, pending, failed| {
        let mut rows = report.rows.iter().filter(|r| r.id.as_str() == Some(id));
        let row = rows
            .next()
            .unwrap_or_else(|| panic!("Usage is missing {id}"));
        assert!(rows.next().is_none(), "duplicate Usage row {id}");
        assert_eq!(row.observations.unwrap().get(), total, "{id}");
        assert_eq!(row.pending.unwrap().get(), pending, "{id}");
        assert_eq!(row.failed.unwrap().get(), failed, "{id}");
        assert_eq!(row.unknown.unwrap().get(), 0, "{id}");
        assert_eq!(row.basis.as_str(), Some("observational"));
        assert_eq!(row.unit.as_str(), Some("tool_call"));
        assert_eq!(
            row.reason.as_ref().unwrap().as_str(),
            Some("downstream_use_unobserved")
        );
        assert_eq!(row.status.as_str(), Some("insufficient_evidence"));
        assert!(
            row.verified.is_none()
                && row.effect.is_none()
                && row.lower.is_none()
                && row.upper.is_none()
        );
        assert!(
            row.known_cost.is_none() && row.cost_per_verified.is_none() && row.priced.is_none()
        );
        assert!(
            row.logical.is_none()
                && row.physical.is_none()
                && row.tokens.is_none()
                && row.arms.is_none()
        );
    };
    for (report, running, failed) in [(&pending, 1, 0), (&settled, 0, 1)] {
        assert!(checked(report).is_none());
        let public = stringify_json(&report.encode());
        for private in [
            "cobalt-orchid-364",
            "tools.session_control(",
            session.title.as_str().unwrap(),
            session.id.as_lossless().as_str().unwrap(),
            session.project_id.as_lossless().as_str().unwrap(),
            session.location.directory.as_lossless().as_str().unwrap(),
            input.as_lossless().as_str().unwrap(),
            output.assistant.as_lossless().as_str().unwrap(),
            call.id.as_str().unwrap(),
            error.message.as_str().unwrap(),
        ] {
            assert!(
                !public.contains(private),
                "raw tool or Session data entered Usage"
            );
        }
        check(report, "tool.execute", 1, 0, 0);
        check(report, "tool.session_control", 4, running, failed);
        check(report, "action.session_control.history", 3, running, failed);
    }
    e.shutdown().await;
    for report in [&pending, &settled] {
        check(report, "action.session_control.get", 1, 0, 0);
        assert_eq!(
            report
                .rows
                .iter()
                .filter(|r| r
                    .id
                    .as_str()
                    .is_some_and(|s| s.starts_with("tool.") || s.starts_with("action.")))
                .count(),
            4
        );
    }
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_observes_a_different_roots_own_check_without_attributing_benefit() {
    let e = Exercise::new(true).await;
    let client = e.workspace.store.client.clone();
    let reports = crate::exec::spawn_blocking(move || reports::start(client))
        .await
        .unwrap();
    let source = &e.workspace.session;
    let first = e.exercise(source, Check::Usage, None).await;
    e.commit(source, &first).await;
    let previous = e.window().unwrap();
    let [prior] = previous.0.as_slice() else {
        panic!("missing first result")
    };
    assert!(prior.verified);
    assert_eq!(prior.tests, 3);
    let history = prior.history.unwrap();
    assert_eq!(
        (
            history.attempts,
            history.scans,
            history.reuses,
            history.facts,
            history.bytes
        ),
        (2, 1, 1, 1, first.history_bytes)
    );
    assert!(
        serde_json::to_value(prior)
            .unwrap()
            .get("strategy")
            .is_none()
    );

    let target = e.other_root(false).await;
    let next = e
        .exercise(&target, Check::Meeting, Some(&prior.event))
        .await;
    assert_ne!(first.input, next.input);
    assert_eq!(e.staged(&target, &next), Some(true));
    assert_eq!(
        serde_json::to_value(e.window().unwrap()).unwrap(),
        serde_json::to_value(&previous).unwrap()
    );
    e.commit(&target, &next).await;
    let window = e.window().unwrap();
    let [unchanged, current] = window.0.as_slice() else {
        panic!("expected two distinct roots")
    };
    assert_eq!(
        serde_json::to_value(unchanged).unwrap(),
        serde_json::to_value(prior).unwrap()
    );
    assert_eq!(current.owner, owner_key(target.id.as_lossless()));
    assert_eq!(prior.family, current.family);
    assert_ne!(prior.proof, current.proof);
    assert_ne!(prior.event, current.event);
    assert!(current.verified);
    assert_eq!(current.tests, 6);
    let evidence = current.history.unwrap();
    assert_eq!(
        (
            evidence.attempts,
            evidence.scans,
            evidence.reuses,
            evidence.facts,
            evidence.bytes
        ),
        (2, 1, 1, 1, next.history_bytes)
    );

    let views = usage_view::Service::new(e.workspace.store.clone(), None);
    views.track_harness(&e.workspace.configuration.roots().data, &e.ledger);
    let report = published(&views, &e).await;
    let row = checked(&report).unwrap();
    assert_eq!(row.observations.unwrap().get(), 2);
    assert_eq!(row.verified.unwrap().get(), 2);
    assert_eq!(row.unknown.unwrap().get(), 0);
    assert_eq!(row.basis.as_str(), Some("observed"));
    assert_eq!(row.status.as_str(), Some("insufficient_evidence"));
    assert_eq!(
        row.reason.as_ref().unwrap().as_str(),
        Some("no_paired_control")
    );
    assert!(row.assigned.is_none() && row.exposed.is_none());
    assert!(row.effect.is_none() && row.lower.is_none() && row.upper.is_none());
    assert!(row.arms.is_none() && row.known_cost.is_none() && row.cost_per_verified.is_none());
    let record = serde_json::to_value(current).unwrap();
    let strategy = &record["strategy"];
    let label = row
        .receipt
        .as_str()
        .unwrap()
        .contains("Receipt-first v1: 1 planned, 1 followed");
    assert_eq!(
        (strategy["revision"].as_str(), label),
        (Some("receipt_first_v1"), true),
        "expected the versioned observation in both the window and prepared report"
    );
    assert_eq!(strategy["followed"], true);
    assert_eq!(strategy["sent"], false);
    assert_eq!(strategy["reference"].as_str(), Some(prior.event.as_str()));
    assert_eq!(strategy.as_object().unwrap().len(), 4);
    assert!(
        row.receipt
            .as_str()
            .unwrap()
            .contains("No guidance sent. Not a measure of benefit.")
    );
    let public = stringify_json(&row.encode());
    for private in [
        CHECK,
        SECOND,
        "usage-features",
        "meeting.test",
        &prior.owner,
        &prior.event,
        &prior.proof,
        &current.owner,
        &current.proof,
    ] {
        assert!(!public.contains(private));
    }
    reply::rate(
        &e.workspace.store,
        &source.id,
        &first.reply,
        Some(msg::Rating::Down),
        WallClock.now(),
    )
    .await
    .unwrap();
    let updated = e.window().unwrap();
    let [remaining] = updated.0.as_slice() else {
        panic!("only the independent check should remain")
    };
    let mut own_work = record;
    assert!(
        own_work
            .as_object_mut()
            .unwrap()
            .remove("strategy")
            .is_some()
    );
    assert_eq!(serde_json::to_value(remaining).unwrap(), own_work);
    let revised = published(&views, &e).await;
    let retained = checked(&revised).unwrap();
    assert_eq!(retained.observations.unwrap().get(), 1);
    assert_eq!(retained.verified.unwrap().get(), 1);
    assert!(
        retained
            .receipt
            .as_str()
            .unwrap()
            .contains("Receipt-first v1: 0 planned, 0 followed")
    );
    drop(views);
    crate::exec::spawn_blocking(move || drop(reports))
        .await
        .unwrap();
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn receipt_first_revoked_after_binding_keeps_only_the_independently_verified_check() {
    let e = Exercise::new(true).await;
    let source = &e.workspace.session;
    let first = e.exercise(source, Check::Usage, None).await;
    e.commit(source, &first).await;
    let previous = e.window().unwrap();
    let [prior] = previous.0.as_slice() else {
        panic!("expected the source check")
    };
    assert!(prior.verified);
    let target = e.other_root(false).await;
    let next = e
        .exercise(&target, Check::Meeting, Some(&prior.event))
        .await;
    assert_eq!(e.staged(&target, &next), Some(true));
    {
        let pending = e.workspace.store.pipeline.checked.0.lock().unwrap();
        let work = pending.get(&target.id).unwrap();
        let bound = serde_json::to_value(&work.record).unwrap();
        assert_eq!(
            bound["strategy"]["reference"].as_str(),
            Some(prior.event.as_str())
        );
        assert_eq!(bound["strategy"]["followed"], true);
    }
    reply::rate(
        &e.workspace.store,
        &source.id,
        &first.reply,
        Some(msg::Rating::Down),
        WallClock.now(),
    )
    .await
    .unwrap();
    assert!(e.window().is_none());
    let receipt = e.commit(&target, &next).await;
    let observed = e.window().unwrap();
    let [retained] = observed.0.as_slice() else {
        panic!("lost or duplicate observation")
    };
    assert!(retained.verified);
    assert_eq!(retained.owner, owner_key(target.id.as_lossless()));
    assert_ne!(retained.proof, prior.proof);
    assert_eq!(retained.time, receipt.created);
    assert_eq!(retained.tests, 6);
    assert_eq!(retained.history.unwrap().reuses, 1);
    assert!(
        serde_json::to_value(retained)
            .unwrap()
            .get("strategy")
            .is_none()
    );
    e.shutdown().await;
}

fn check_receipt(record: &super::Record, run: &Run, tests: u32, reuse: Reuse) {
    assert!(
        record.verified,
        "{reuse:?} must not erase the independent check"
    );
    assert_eq!(record.tests, tests);
    let history = record
        .history
        .expect("the observed attempts must survive serialization");
    let (attempts, scans) = match reuse {
        Reuse::Replaced | Reuse::MissThenHit => (3, 2),
        _ => (2, 1),
    };
    assert_eq!(
        (
            history.attempts,
            history.scans,
            history.reuses,
            history.facts,
            history.ranges,
            history.bytes
        ),
        (attempts, scans, 1, 1, 0, run.history_bytes),
        "{reuse:?} attempt counts are not a qualification"
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prediction {
    Abstain,
    Unknown,
    Followed,
}

async fn independent_receipts(a: Reuse, b: Reuse, expected: Prediction) {
    let e = Exercise::new(true).await;
    let source = &e.workspace.session;
    let first = e.exercise_reuse(source, Check::Usage, None, a).await;
    assert_eq!(e.staged(source, &first), Some(true));
    e.commit(source, &first).await;
    let previous = e.window().unwrap();
    let [prior] = previous.0.as_slice() else {
        panic!("missing first check")
    };
    check_receipt(prior, &first, 3, a);
    assert!(prior.strategy.is_none());
    let target = e.other_root(false).await;
    let reference = (expected != Prediction::Abstain).then_some(prior.event.as_str());
    let next = e
        .exercise_reuse(&target, Check::Meeting, reference, b)
        .await;
    assert_ne!(first.input, next.input);
    assert_eq!(e.staged(&target, &next), Some(true));
    e.commit(&target, &next).await;
    let pair = e.window().unwrap();
    let [unchanged, current] = pair.0.as_slice() else {
        panic!("expected two independent checks")
    };
    assert_eq!(
        serde_json::to_value(unchanged).unwrap(),
        serde_json::to_value(prior).unwrap()
    );
    check_receipt(current, &next, 6, b);
    assert_eq!(prior.family, current.family);
    assert_ne!(prior.owner, current.owner);
    assert_ne!(prior.proof, current.proof);
    assert!(prior.time < current.time);
    let counts = match expected {
        Prediction::Abstain => {
            assert!(current.strategy.is_none());
            "0 planned, 0 followed, 0 unknown"
        }
        Prediction::Unknown | Prediction::Followed => {
            let strategy = current
                .strategy
                .as_ref()
                .expect("the prediction must remain bound");
            assert_eq!(strategy.reference, prior.event);
            assert!(!strategy.sent);
            if expected == Prediction::Unknown {
                assert_eq!(strategy.followed, None);
                "1 planned, 0 followed, 1 unknown"
            } else {
                assert_eq!(strategy.followed, Some(true));
                "1 planned, 1 followed, 0 unknown"
            }
        }
    };

    let client = e.workspace.store.client.clone();
    let reports = crate::exec::spawn_blocking(move || reports::start(client))
        .await
        .unwrap();
    let views = usage_view::Service::new(e.workspace.store.clone(), None);
    views.track_harness(&e.workspace.configuration.roots().data, &e.ledger);
    let report = published(&views, &e).await;
    let row = checked(&report).unwrap();
    assert_eq!(row.observations.unwrap().get(), 2);
    assert_eq!(row.verified.unwrap().get(), 2);
    assert_eq!(row.unknown.unwrap().get(), 0);
    let receipt = row.receipt.as_str().unwrap();
    assert!(
        receipt.contains("2/2 latest eligible checks had complete first-pass results (9 tests,")
    );
    assert!(
        receipt.contains(&format!(
            "Receipt-first v1: {counts}. No guidance sent. Not a measure of benefit."
        )),
        "{a:?} → {b:?}"
    );
    assert_eq!(row.basis.as_str(), Some("observed"));
    assert_eq!(row.status.as_str(), Some("insufficient_evidence"));
    assert_eq!(
        row.reason.as_ref().unwrap().as_str(),
        Some("no_paired_control")
    );
    assert!(row.assigned.is_none() && row.exposed.is_none() && row.arms.is_none());
    assert!(row.effect.is_none() && row.lower.is_none() && row.upper.is_none());
    let public = stringify_json(&row.encode());
    for private in [
        "Earlier check:",
        "usage-features",
        "meeting.test",
        &prior.event,
        &current.event,
        &prior.owner,
        &current.owner,
        &prior.proof,
        &current.proof,
    ] {
        assert!(!public.contains(private));
    }
    drop(views);
    crate::exec::spawn_blocking(move || drop(reports))
        .await
        .unwrap();
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_omitted_reuse_cannot_seed_another_root() {
    independent_receipts(Reuse::Omitted, Reuse::Returned, Prediction::Abstain).await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_replaced_evidence_cannot_seed_another_root_after_a_new_scan() {
    independent_receipts(Reuse::Replaced, Reuse::Returned, Prediction::Abstain).await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_replayed_miss_before_an_unrelated_hit_cannot_seed_another_root() {
    independent_receipts(Reuse::MissThenHit, Reuse::Returned, Prediction::Abstain).await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_follow_through_is_unknown_for_omitted_or_replaced_reuse() {
    for current in [Reuse::Omitted, Reuse::Replaced] {
        independent_receipts(Reuse::Returned, current, Prediction::Unknown).await;
    }
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn receipt_first_returned_same_range_counts_once_without_another_scan() {
    independent_receipts(Reuse::Returned, Reuse::Returned, Prediction::Followed).await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn receipt_first_summary_requires_the_supporting_check_inside_both_read_windows() {
    let e = Exercise::new(true).await;
    let source = &e.workspace.session;
    let first = e.exercise(source, Check::Usage, None).await;
    let first_receipt = e.commit(source, &first).await;
    let previous = e.window().unwrap();
    let [prior] = previous.0.as_slice() else {
        panic!("missing supporting check")
    };
    let target = e.other_root(false).await;
    let next = e
        .exercise(&target, Check::Meeting, Some(&prior.event))
        .await;
    let next_receipt = e.commit(&target, &next).await;
    let window = e.window().unwrap();
    let [prior, later] = window.0.as_slice() else {
        panic!("expected two independent checks")
    };
    check_receipt(prior, &first, 3, Reuse::Direct);
    check_receipt(later, &next, 6, Reuse::Direct);
    assert_eq!(prior.time, first_receipt.created);
    assert_eq!(later.time, next_receipt.created);
    assert!(prior.time < later.time);
    assert_ne!(prior.owner, later.owner);
    assert_ne!(prior.proof, later.proof);
    let bound = later.strategy.as_ref().unwrap();
    assert_eq!(bound.reference, prior.event);
    assert_eq!(bound.followed, Some(true));

    let stored = || {
        e.workspace
            .store
            .client
            .snapshot()
            .unwrap()
            .get::<resources::KvTable>(&key(&VERIFIED_WINDOW.into()))
            .unwrap()
            .unwrap()
    };
    let durable = stored();
    let original = serde_json::to_value(&window).unwrap();
    let repositories = BTreeSet::from([source.project_id.as_lossless().as_str().unwrap()]);
    let summary = |since, now| window.summary(&repositories, since, now).unwrap();
    assert_eq!(super::TTL, 30 * 86_400_000);
    let boundary = prior.time + super::TTL;
    let eligible = summary(0, boundary);
    let expired = summary(0, boundary + 1);
    let restricted = summary(prior.time + 1, later.time);
    let restored = summary(prior.time, later.time);
    assert!(
        window
            .summary(&repositories, 0, later.time + super::TTL + 1)
            .is_none()
    );
    assert_eq!(serde_json::to_value(&window).unwrap(), original);
    assert_eq!(stored(), durable);
    e.shutdown().await;

    let credits = |s: &super::Summary| (s.planned, s.followed, s.unobserved, s.comparable);
    for both in [eligible, restored] {
        assert_eq!(
            (both.tasks, both.verified, both.tests, both.actions),
            (2, 2, 9, 8)
        );
        assert_eq!(both.bytes, first.history_bytes + next.history_bytes);
        assert_eq!(credits(&both), (1, 1, 0, 1));
    }
    for own in [&expired, &restricted] {
        assert_eq!(
            (own.tasks, own.verified, own.tests, own.actions),
            (1, 1, 6, 4)
        );
        assert_eq!(
            (
                own.known,
                own.searches,
                own.scans,
                own.reused,
                own.ranges,
                own.bytes
            ),
            (1, 2, 1, 1, 0, next.history_bytes)
        );
        assert_eq!(own.opportunities, 0);
    }
    assert_eq!(
        [credits(&expired), credits(&restricted)],
        [(0, 0, 0, 0); 2],
        "TTL and consent must each exclude credit for an ineligible supporting check"
    );
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn receipt_first_legacy_prior_loses_only_the_dependent_strategy_on_save_and_decode() {
    let e = Exercise::new(true).await;
    let source = &e.workspace.session;
    let first = e.exercise(source, Check::Usage, None).await;
    e.commit(source, &first).await;
    let previous = e.window().unwrap();
    let [prior] = previous.0.as_slice() else {
        panic!("missing first check")
    };
    let target = e.other_root(false).await;
    let next = e
        .exercise(&target, Check::Meeting, Some(&prior.event))
        .await;
    e.commit(&target, &next).await;
    let mut pair = e.window().unwrap();
    let [source, dependent] = pair.0.as_mut_slice() else {
        panic!("expected two independent checks")
    };
    check_receipt(source, &first, 3, Reuse::Direct);
    check_receipt(dependent, &next, 6, Reuse::Direct);
    let bound = dependent.strategy.as_ref().unwrap();
    assert_eq!(bound.reference, source.event);
    assert_eq!(bound.followed, Some(true));

    let client = &e.workspace.store.client;
    let raw_window = || {
        let document = resources::get_kv(&client.snapshot().unwrap(), &VERIFIED_WINDOW.into())
            .unwrap()
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&stringify_json(document.value())).unwrap()
    };
    let mut legacy = raw_window();
    assert_eq!(
        legacy[0]["history"]
            .as_object_mut()
            .unwrap()
            .remove("reused_fact"),
        Some(serde_json::Value::Bool(true))
    );
    let mut expected = legacy.clone();
    assert!(
        expected[1]
            .as_object_mut()
            .unwrap()
            .remove("strategy")
            .is_some()
    );
    let decoded = Window::decode(&parse_json(&legacy.to_string()).unwrap())
        .expect("legacy checks remain readable");
    assert!(decoded.0[1].strategy.is_none());
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        expected,
        "legacy read"
    );

    source.history = decoded.0[0].history;
    assert_eq!(
        serde_json::to_value(&pair).unwrap(),
        legacy,
        "save must start with the stale binding"
    );
    client
        .submit(move |tx| pair.save(tx, WallClock.now()))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        raw_window(),
        expected,
        "Window::save must prune before the next read"
    );
    assert_eq!(serde_json::to_value(e.window().unwrap()).unwrap(), expected);
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn receipt_first_abstains_without_independent_current_authorized_reuse() {
    for (initial, same_owner, same_check, denied, revoked) in [
        (Check::Usage, true, false, false, false),
        (Check::Usage, false, true, false, false),
        (Check::Usage, false, false, true, false),
        (Check::Usage, false, false, false, true),
        (Check::NoHistory, false, false, false, false),
        (Check::SearchOnly, false, false, false, false),
        (Check::Incomplete, false, false, false, false),
    ] {
        let e = Exercise::new(true).await;
        let source = &e.workspace.session;
        let first = e.exercise(source, initial, None).await;
        e.commit(source, &first).await;
        let window = e.window().unwrap();
        let [prior] = window.0.as_slice() else {
            panic!("missing baseline observation")
        };
        assert_eq!(prior.verified, initial != Check::Incomplete);
        match initial {
            Check::NoHistory => assert!(prior.history.is_none()),
            Check::SearchOnly => {
                let progress = prior.history.unwrap();
                assert_eq!((progress.scans, progress.facts, progress.reuses), (1, 1, 0));
            }
            _ => assert_eq!(prior.history.unwrap().reuses, 1),
        }
        if revoked {
            reply::rate(
                &e.workspace.store,
                &source.id,
                &first.reply,
                Some(msg::Rating::Down),
                WallClock.now(),
            )
            .await
            .unwrap();
            assert!(e.window().is_none());
        }
        let other = if same_owner {
            source.clone()
        } else {
            e.other_root(denied).await
        };
        let next = e
            .exercise(
                &other,
                if same_check {
                    Check::Usage
                } else {
                    Check::Meeting
                },
                None,
            )
            .await;
        assert_eq!(e.staged(&other, &next), (!denied).then_some(true));
        e.commit(&other, &next).await;
        let observed = e.window().unwrap();
        let current = observed
            .0
            .iter()
            .find(|r| r.owner == owner_key(other.id.as_lossless()));
        if denied {
            assert!(current.is_none());
        } else {
            let current = current.unwrap();
            assert!(current.verified);
            assert_eq!(current.proof == prior.proof, same_check);
            assert_eq!(current.owner == prior.owner, same_owner);
        }
        for record in observed.0 {
            assert!(
                serde_json::to_value(record)
                    .unwrap()
                    .get("strategy")
                    .is_none(),
                "unexpected strategy for {initial:?}, same_owner={same_owner} same_check={same_check} denied={denied} revoked={revoked}"
            );
        }
        e.shutdown().await;
    }
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies, native shell and analytics"]
async fn first_pass_reaches_the_scoped_dashboard_once_and_incomplete_work_stays_unknown() {
    let e = Exercise::new(true).await;
    let session = &e.workspace.session;
    let client = e.workspace.store.client.clone();
    let reports = crate::exec::spawn_blocking(move || reports::start(client))
        .await
        .unwrap();
    let run = e.exercise(session, Check::Usage, None).await;
    assert_eq!(e.staged(session, &run), Some(true));
    assert!(
        e.window().is_none(),
        "provisional evidence escaped before commit"
    );
    let receipt = e.commit(session, &run).await;
    let window = e.window().expect("completed work was not observed");
    let [record] = &window.0[..] else {
        panic!("duplicate or missing outcome")
    };
    assert!(record.verified);
    assert_eq!((record.steps, record.actions, record.tests), (3, 4, 3));
    assert_eq!(record.lookups, 0);
    assert_eq!(record.owner, owner_key(session.id.as_lossless()));
    assert_eq!(record.time, receipt.created);
    let progress = record.history.expect("selected history was lost");
    assert_eq!(
        (
            progress.attempts,
            progress.scans,
            progress.reuses,
            progress.facts,
            progress.bytes
        ),
        (2, 1, 1, 1, run.history_bytes)
    );
    let project = session.project_id.as_lossless().as_str().unwrap();
    assert!(
        window
            .summary(&BTreeSet::new(), 0, receipt.created)
            .is_none()
    );
    assert!(
        window
            .summary(
                &BTreeSet::from([project]),
                0,
                receipt.created + super::TTL + 1
            )
            .is_none()
    );
    let views = usage_view::Service::new(e.workspace.store.clone(), None);
    assert!(checked(&published(&views, &e).await).is_none());
    views.track_harness(&e.workspace.configuration.roots().data, &e.ledger);
    let report = published(&views, &e).await;
    let row = checked(&report).expect("verified row missing");
    assert_eq!(row.observations.unwrap().get(), 1);
    assert_eq!(row.verified.unwrap().get(), 1);
    assert_eq!(row.unknown.unwrap().get(), 0);
    let receipt = row.receipt.as_str().unwrap();
    assert!(
        receipt.contains("2 attempts, 1 scans, 1 reuses")
            && receipt.contains(&format!("0 missing ranges, {} bytes", run.history_bytes))
    );
    assert!(
        row.effect.is_none()
            && row.known_cost.is_none()
            && row.physical.is_none()
            && row.tokens.is_none()
    );
    for private in [
        CHECK,
        project,
        session.id.as_lossless().as_str().unwrap(),
        run.input.as_lossless().as_str().unwrap(),
        "usage-features",
    ] {
        assert!(!stringify_json(&row.encode()).contains(private));
    }
    let partial = e.exercise(session, Check::Incomplete, None).await;
    assert_eq!(e.staged(session, &partial), Some(false));
    e.commit(session, &partial).await;
    let report = published(&views, &e).await;
    let row = checked(&report).expect("incomplete observation missing");
    assert_eq!(row.observations.unwrap().get(), 1);
    assert_eq!(row.verified.unwrap().get(), 0);
    assert_eq!(row.unknown.unwrap().get(), 1);
    assert!(row.effect.is_none() && row.known_cost.is_none());
    reply::rate(
        &e.workspace.store,
        &session.id,
        &partial.reply,
        Some(msg::Rating::Down),
        WallClock.now(),
    )
    .await
    .unwrap();
    assert!(e.window().is_none());
    assert!(
        views
            .features(&report.revision)
            .is_none_or(|r| checked(&r).is_none())
    );
    assert!(checked(&published(&views, &e).await).is_none());
    drop(views);
    crate::exec::spawn_blocking(move || drop(reports))
        .await
        .unwrap();
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn a_downvote_after_checkpoint_but_before_commit_vetoes_the_observation() {
    let e = Exercise::new(true).await;
    let session = &e.workspace.session;
    let run = e.exercise(session, Check::Usage, None).await;
    assert_eq!(e.staged(session, &run), Some(true));
    reply::rate(
        &e.workspace.store,
        &session.id,
        &run.reply,
        Some(msg::Rating::Down),
        WallClock.now(),
    )
    .await
    .unwrap();
    e.commit(session, &run).await;
    assert!(
        e.window().is_none(),
        "completion resurrected a downvoted result"
    );
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn reverting_the_verified_task_revokes_the_observation_without_touching_files() {
    let e = Exercise::new(true).await;
    let session = &e.workspace.session;
    let run = e.exercise(session, Check::Usage, None).await;
    e.commit(session, &run).await;
    assert!(e.window().unwrap().0[0].verified);
    let repository = e.repository().await.repository.unwrap();
    let snapshots = GitSnapshots::new(
        Arc::new(git::Service::new(64 * 1024)),
        e.workspace.configuration.roots().data.clone(),
        repository.id,
        repository.directory,
        session
            .location
            .directory
            .as_lossless()
            .to_utf8()
            .unwrap()
            .into(),
        false,
    );
    let undo = revert::stage(
        &e.workspace.store,
        &snapshots,
        session,
        &run.input,
        false,
        WallClock.now(),
    )
    .await
    .unwrap();
    assert_eq!(undo.message_id, run.input);
    assert!(undo.files.is_none_or(|files| files.is_empty()));
    assert!(e.window().is_none());
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn completion_is_not_consent_or_repository_read_authority() {
    let e = Exercise::new(false).await;
    let session = &e.workspace.session;
    let run = e.exercise(session, Check::Usage, None).await;
    assert_eq!(e.staged(session, &run), None);
    Exercise::enable_collection(&e.workspace).await;
    e.commit(session, &run).await;
    assert!(
        e.window().is_none(),
        "late consent enabled retrospective collection"
    );
    let denied = e.other_root(true).await;
    let run = e.exercise(&denied, Check::Usage, None).await;
    assert_eq!(e.staged(&denied, &run), None);
    e.commit(&denied, &run).await;
    assert!(e.window().is_none(), "memory_read denial ignored");
    e.workspace
        .recall
        .memory
        .configure(memory::Limits {
            enabled: false,
            ..Default::default()
        })
        .unwrap();
    assert!(!e.repository().await.enabled);
    let run = e.exercise(session, Check::Usage, None).await;
    assert_eq!(e.staged(session, &run), None);
    e.commit(session, &run).await;
    assert!(
        e.window().is_none(),
        "disabled memory still recorded a result"
    );
    e.shutdown().await;
}

#[compio::test]
#[ignore = "local integration: requires Bun, installed apps/shared dependencies and native shell"]
async fn newer_input_blocks_a_late_completion_and_never_publishes_staged_evidence() {
    let e = Exercise::new(true).await;
    let session = &e.workspace.session;
    let run = e.exercise(session, Check::Usage, None).await;
    assert_eq!(e.staged(session, &run), Some(true));
    let newer = e.admit(session, &format!("Run `{SECOND}`")).await;
    assert_ne!(newer, run.input);
    assert!(
        e.completion
            .commit(&session.id, e.active())
            .await
            .unwrap()
            .is_none()
    );
    assert!(e.window().is_none());
    assert!(e.local.remove_harness_run(&session.id).is_some());
    e.shutdown().await;
}
