use crate::{
    harness::{Engine, signal},
    resources::recall::event::Lessons,
    session::recall::{Context, lessons::Access},
};
use std::{
    collections::BTreeMap,
    ops::Bound,
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_schema::session;

const MAX_CHECKPOINTS: usize = 64;
const CARRY_TTL: Duration = Duration::from_secs(30 * 60);

pub(super) struct Checkpoint {
    after: i64,
    detector: signal::Detector,
    pub(super) success: Option<super::success::Detector>,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Checkpoints(BTreeMap<session::Id, Checkpoint>);

impl Checkpoints {
    pub fn take(&mut self, id: &session::Id) -> Option<Checkpoint> {
        self.0.remove(id)
    }

    pub fn save(&mut self, id: &session::Id, checkpoint: Checkpoint) {
        if self.0.len() >= MAX_CHECKPOINTS
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, checkpoint)| checkpoint.started)
                .map(|(id, _)| id.clone())
        {
            self.0.remove(&oldest);
            tracing::warn!(reason = "checkpoint-capacity", "Harness history gap");
        }
        self.0.insert(id.clone(), checkpoint);
    }

    pub fn prune(&mut self) {
        let before = self.0.len();
        self.0
            .retain(|_, checkpoint| checkpoint.started.elapsed() < CARRY_TTL);
        if self.0.len() != before {
            tracing::warn!(reason = "checkpoint-expired", "Harness history gap");
        }
    }
}

impl Checkpoint {
    pub fn scan(
        store: &super::Service,
        id: &session::Id,
        previous: Option<Self>,
        start: i64,
    ) -> Result<Option<Self>, super::Error> {
        use crate::session::history;
        let snapshot = store.client.snapshot()?;
        let last = history::latest_seq(&snapshot, id)?.unwrap_or(-1);
        let ordinary = previous.is_none()
            && ycoding_store::resources::telemetry_allowed(&snapshot, &[]).unwrap_or(false);
        drop(snapshot);
        let mut current = match previous {
            Some(previous) if previous.after == start && previous.started.elapsed() < CARRY_TTL => {
                previous
            }
            previous => {
                if previous.is_some() {
                    tracing::warn!(reason = "checkpoint-changed", "Harness history gap");
                }
                Self {
                    after: start,
                    detector: signal::Detector::default(),
                    success: ordinary.then(super::success::Detector::default),
                    started: Instant::now(),
                }
            }
        };
        if !ordinary {
            current.success = None;
        }
        if last < start || last.saturating_sub(start) > 512 {
            return Ok(None);
        }
        if last > start
            && !history::read_each(
                &store.client,
                id.as_lossless(),
                Bound::Excluded(start),
                Bound::Included(last),
                |_, message| {
                    current.detector.push(id, &message);
                    if let Some(success) = &mut current.success {
                        success.observe(&message);
                    }
                },
            )?
        {
            return Ok(None);
        }
        current.after = last;
        Ok(Some(current))
    }

    pub fn unanswered(&self) -> bool {
        self.detector.unanswered()
    }

    pub(super) async fn scoped_trigger(
        self,
        services: &super::Services,
        recall: &Context,
        session: &session::Id,
    ) -> Option<(session::Id, String, signal::Trigger)> {
        let mut trigger = self.detector.finish()?;
        let owner = services.store.get_async(session).await.ok()??;
        if owner.location != services.location {
            return None;
        }
        let agent = services
            .agents
            .snapshot()
            .resolve(owner.agent.as_ref())?
            .id
            .clone();
        if agent.as_str() == Some(crate::session::analysis::AGENT) {
            return None;
        }
        let access = Access::open(
            &services.store,
            &recall.memory,
            &recall.permissions,
            services.configuration.as_ref()?,
            &owner,
            &agent,
        )
        .await?;
        if let Some(path) = trigger.path.take() {
            trigger.path = Some(access.relative_path(path).await?);
        }
        Some((
            access.scope().family.clone(),
            agent.to_utf8().ok()?,
            trigger,
        ))
    }
}

#[derive(Clone)]
pub struct Hooks {
    pub engine: Arc<Engine>,
    pub lessons: Option<Arc<dyn Lessons>>,
}

impl Hooks {
    pub fn new(engine: Engine) -> Self {
        let engine = Arc::new(engine);
        Self {
            lessons: Some(engine.clone()),
            engine,
        }
    }
}

#[cfg(test)]
pub(super) mod telemetry_exposure {
    use super::super::*;
    use crate::{
        resources::{catalog::Catalog, recall::event::Event, tool_output_store},
        session::{
            read_instructions, recall::replay::telemetry_exposure::Workspace,
            run_coordinator::InterruptReason,
        },
        tools::{
            builtin::{
                filesystem::Paths,
                read::Read,
                read_filesystem::{self, Page, ReadError},
            },
            context::policy::LeafPolicy,
            registry::Options,
        },
    };
    use std::{ops::Bound, path::Path, sync::atomic::Ordering, time::Duration};
    use ycoding_store::resources::{RequestTable, UsageAnalyticsRequestTable};

    pub(in crate::session::runner) fn local(workspace: &Workspace) -> Local {
        let configuration = &workspace.configuration;
        let roots = configuration.roots();
        let clock = Arc::new(WallClock);
        Local::new(Services {
            store: workspace.store.clone(),
            events: workspace.events.clone(),
            location: workspace.session.location.clone(),
            agents: DomainState::new(agent::Service::new(
                agent::builtin::catalog(roots, session::Scope::Bound).unwrap(),
            )),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            credentials: credential::Service::new(workspace.store.client.clone()),
            tools: Arc::new(Registry::new(
                Arc::new(tool_output_store::Store::new(roots)),
                Some(configuration.clone()),
                Default::default(),
                Arc::new(|left, right| left.cmp(right)),
            )),
            attachments: Arc::new(attachment_store::Store::new(roots.data.clone()).unwrap()),
            instructions: Vec::new(),
            analysis: None,
            generation: crate::generation_activity::Service::new(clock.now(), clock.nanos()),
            clock,
            executor: Arc::new(Executor::default_http()),
            compaction: Default::default(),
            guardrails: workspace.guardrails.clone(),
            helpers: Default::default(),
            claude: None,
            auth: None,
            skill_resolver: None,
            snapshots: None,
            configuration: Some(configuration.clone()),
            image_analyzer: None,
            extensions: Vec::new(),
            session_tools: None,
        })
    }

    #[compio::test]
    async fn interrupted_cleanup_does_not_wait_again_on_a_consumed_after_receipt() {
        let workspace = Workspace::new().await;
        let local = local(&workspace);
        let id = &workspace.session.id;
        let active = local.start_harness_run(id).unwrap();
        let start = history::latest_seq(&workspace.store.client.snapshot().unwrap(), id)
            .unwrap()
            .unwrap_or(-1);
        active.lock().await.after = Some(start);
        let interrupted = Err(Error::Interrupted(InterruptReason::User));
        local
            .finish_harness_run(id, &active, &interrupted)
            .await
            .unwrap();
        assert!(active.lock().await.after.is_none());
        assert!(local.harness_marks().take(id).is_some());
        crate::exec::timeout(
            Duration::from_secs(2),
            local.cleanup(id.clone(), interrupted),
        )
        .await
        .expect("cleanup re-polled the consumed Harness receipt")
        .unwrap();
        let events = workspace
            .store
            .client
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::EventTable>(Bound::Unbounded, Bound::Unbounded, 16)
            .unwrap();
        let run = active.lock().await.id.clone();
        for kind in ["session.harness.before.1", "session.harness.after.1"] {
            let matching: Vec<_> = events
                .iter()
                .filter(|event| event.type_.as_str() == Some(kind))
                .collect();
            assert_eq!(matching.len(), 1);
            let JsonValue::Object(fields) = &matching[0].data else {
                panic!("expected a lifecycle event")
            };
            assert_eq!(
                fields.get(&"runID".into()),
                Some(&JsonValue::String(run.as_lossless().clone()))
            );
            if kind == "session.harness.after.1" {
                assert_eq!(
                    fields.get(&"outcome".into()),
                    Some(&JsonValue::String("interrupted".into()))
                );
            }
        }
        assert!(local.remove_harness_run(id).is_none());
    }

    fn selection(request: &llm::Request) -> ycoding_schema::model::Ref {
        ycoding_schema::model::Ref {
            id: request.model.id.clone(),
            provider_id: request.model.provider.clone(),
            variant: None,
            profile: None,
        }
    }

    pub(in crate::session::runner) async fn step(
        local: &Local,
        session: &session::Info,
        request: &llm::Request,
    ) -> (Arc<Work>, publisher::Publisher) {
        let services = &local.0.services;
        let assistant = local
            .start_step(
                local,
                &session.id,
                session.agent.as_ref().unwrap(),
                &selection(request),
            )
            .await
            .unwrap();
        let work = local
            .0
            .active
            .lock()
            .unwrap()
            .get(&session.id)
            .unwrap()
            .clone();
        let output = publisher::Publisher::new(
            services.store.clone(),
            services.events.clone(),
            services.location.clone(),
            session.id.clone(),
            assistant,
            request.model.route.provider_metadata_key.clone().unwrap(),
            work.queue.clone(),
        );
        (work, output)
    }

    async fn recording(workspace: &Workspace, request: &llm::Request) -> Recording {
        let session = &workspace.session;
        let route = &request.model.route;
        let begin = provider_request::Begin {
            session: session.id.clone(),
            model: selection(request),
            route_id: route.id.clone(),
            connection_identity_digest: None,
            prompt_cache_key: prompt_cache::namespace(&prompt_cache::Namespace {
                scope: None,
                project_id: text(&session.project_id),
                directory: text(&session.location.directory),
                workspace_id: session.location.workspace_id.as_ref().map(text),
                provider_id: text(&request.model.provider),
                model_id: request.model.id.clone(),
                account_identity_digest: None,
            }),
            system_digest: prompt_cache::system_digest(&request.system),
            tool_digest: prompt_cache::tool_digest(&request.tools),
        };
        let authority = workspace
            .store
            .continuation_authority(&session.id)
            .await
            .unwrap();
        let model_id = request.model.id.to_utf8().unwrap();
        let fingerprint = continuation::Fingerprint {
            session: session.id.as_lossless().clone(),
            context_revision: authority.context_revision,
            continuation_generation: authority.generation,
            provider: request.model.provider.0.to_utf8().unwrap(),
            route_id: route.id.clone(),
            model_id: model_id.clone(),
            variant: None,
            connection_identity_digest: prompt_cache::sha256(&route.endpoint.base_url),
            represented_through_message_id: None,
            represented_message_count: 0,
            prompt_cache_key: begin.prompt_cache_key.clone(),
            instructions_digest: continuation::instructions_digest(&request.system, &[]),
            tools_digest: begin.tool_digest.clone(),
            options_digest: continuation::options_digest(request),
            volatile_context_digest: continuation::volatile_digest(&request.messages),
        };
        Recording {
            tracked: Tracked {
                pending: workspace
                    .store
                    .begin_provider_request(&begin)
                    .await
                    .unwrap(),
                begin,
                continuation: ContinuationPlan {
                    fingerprint,
                    eligible: false,
                    used: false,
                },
                project: None,
            },
            agent: session.agent.clone().unwrap(),
            costs: Vec::new(),
            route_id: route.id.clone(),
            api_model_id: model_id,
        }
    }

    #[compio::test]
    async fn failing_reprepare_preserves_the_prior_transport_attempt_once_with_unknown_charge() {
        let workspace = Workspace::new().await;
        let local = local(&workspace);
        let id = &workspace.session.id;
        let mut request = workspace.request();
        Arc::make_mut(&mut request.model.route).endpoint.base_url = "http://127.0.0.1:0".into();
        let (work, output) = step(&local, &workspace.session, &request).await;
        let recording = recording(&workspace, &request).await;
        let pending = recording.tracked.pending.clone();
        let agent = recording.agent.clone();
        *work.recording.lock().unwrap() = Some(recording);
        let mut output = Arc::new(output);
        let mut consumption = Consumption {
            ids: &[],
            observed: false,
        };
        let attempt = local
            .physical(
                &request,
                &mut output,
                Arc::new(local.0.services.tools.materialize(&[])),
                &agent,
                &work,
                &mut consumption,
            )
            .await;
        let Err(AttemptError::Provider {
            failure,
            stream: false,
        }) = attempt
        else {
            panic!("expected a real connection failure")
        };
        assert_eq!(failure.reason, provider_error::Reason::Transport);
        work.settle_handoff(LessonTransport::Aborted).await;
        let attempts = work.attempts.load(Ordering::Relaxed);
        assert_eq!(attempts, 1);
        let usage = work.request_usage(None, &[], &request.model.route.id, None);
        assert!(!usage.usage_reported && usage.cost.is_none());
        let mut restart = Some(Restart {
            assistant: work.assistant.clone(),
            attempts,
            pending: Some(pending.clone()),
            usage,
        });
        let failure = ai_error(failure);
        local
            .fail_restarted(&local, id, &mut restart, &failure)
            .await;
        assert!(restart.is_none());
        local.cleanup(id.clone(), Err(failure)).await.unwrap();
        let snapshot = workspace.store.client.snapshot().unwrap();
        let summary = provider_request::summary_in(&snapshot, id).unwrap();
        assert_eq!(
            (summary.logical.get(), summary.physical.get()),
            (1, 1),
            "failed reprepare lost its prior physical attempt"
        );
        let key = crate::session::key(pending.id.as_lossless());
        let row = snapshot.get::<RequestTable>(&key).unwrap().unwrap();
        assert_eq!(
            row.assistant_message_id.as_ref(),
            Some(work.assistant.as_lossless())
        );
        assert_eq!(
            row.outcome.as_ref().and_then(LosslessString::as_str),
            Some("failed")
        );
        assert_eq!(
            (row.attempts, row.usage_reported, row.cost),
            (1, Some(0), None)
        );
        let analytics = snapshot
            .get::<UsageAnalyticsRequestTable>(&key)
            .unwrap()
            .unwrap();
        assert_eq!(
            (analytics.attempts, analytics.usage_reported, analytics.cost),
            (1, Some(0), None)
        );
    }

    #[compio::test]
    async fn subdirectory_recovery_trigger_and_recall_use_the_same_repository_path() {
        let workspace = Workspace::new().await;
        let local = local(&workspace);
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"));
        let roots = workspace.configuration.roots();
        let read = Read {
            paths: Arc::new(Paths {
                directory: directory.into(),
                data: roots.data.clone(),
                git: Arc::new(crate::platform::git::Service::new(64 * 1024)),
            }),
            policy: Arc::new(LeafPolicy {
                permissions: workspace.recall.permissions.clone(),
                guardrails: workspace.guardrails.clone(),
            }),
            instructions: Arc::new(read_instructions::Service::new(
                workspace.store.clone(),
                directory.into(),
                workspace.configuration.clone(),
            )),
            collator: Arc::new(|left, right| left.cmp(right)),
        };
        let services = &local.0.services;
        let _registration = services
            .tools
            .register(vec![("read".into(), Arc::new(read))], Options::direct())
            .unwrap();
        let agent = services
            .agents
            .snapshot()
            .resolve(workspace.session.agent.as_ref())
            .unwrap()
            .clone();
        let tools = services.tools.materialize(&agent.permissions);
        let id = &workspace.session.id;
        let start = history::latest_seq(&workspace.store.client.snapshot().unwrap(), id)
            .unwrap()
            .unwrap_or(-1);
        let (work, mut output) = step(&local, &workspace.session, &workspace.request()).await;
        let lines = std::fs::read_to_string(directory.join("Cargo.toml"))
            .unwrap()
            .lines()
            .count();
        for offset in [lines + 2, 1] {
            let call = llm::ToolCall {
                id: projector::random_event_id().unwrap().into_lossless(),
                name: "read".into(),
                input: ObjectEncoder::new()
                    .field("path", "Cargo.toml")
                    .field("offset", &(offset as f64))
                    .field("limit", &1.0)
                    .finish(),
                provider_executed: None,
                provider_metadata: None,
            };
            let call = output
                .push(llm::Event::ToolCall(call), services.clock.now())
                .await
                .unwrap()
                .unwrap();
            output.settle().await.unwrap();
            let context = Context::new(
                id.as_lossless().as_str().unwrap(),
                agent.id.as_str().unwrap(),
                work.assistant.as_lossless().as_str().unwrap(),
                call.id.as_str().unwrap(),
            )
            .unwrap();
            let result = tools.invoke("read", call.input, context).await.unwrap();
            let fields = ObjectEncoder::new()
                .field("callID", &call.id)
                .field("executed", &false);
            let (kind, fields) = if let Some(error) = result.error {
                assert!(offset > lines);
                let cause = read_filesystem::read(
                    &directory.join("Cargo.toml"),
                    "Cargo.toml",
                    Page {
                        offset: Some(offset),
                        limit: Some(1),
                    },
                )
                .unwrap_err();
                assert!(matches!(cause, ReadError::Offset(value) if value == offset));
                assert!(cause.to_string().contains("out of range"));
                assert_eq!(error.r#type.as_str(), Some("tool.execution"));
                assert_eq!(error.message.as_str(), Some("Unable to read Cargo.toml"));
                ("session.tool.failed", fields.field("error", &error))
            } else {
                assert_eq!(offset, 1);
                let actual = result.output.unwrap();
                assert!(ycoding_schema::stringify_json(&actual.structured).contains("[package]"));
                (
                    "session.tool.success",
                    fields
                        .field("structured", &actual.structured)
                        .field("content", &actual.content)
                        .field("result", &result.result.to_json()),
                )
            };
            output
                .event(kind, fields.finish(), services.clock.now())
                .await
                .unwrap();
        }
        let checkpoint = super::Checkpoint::scan(&workspace.store, id, None, start)
            .unwrap()
            .unwrap();
        let (family, owner, trigger) = checkpoint
            .scoped_trigger(services, &workspace.recall, id)
            .await
            .expect("read recovery must yield a trigger");
        assert_eq!(&family, id);
        assert_eq!(Some(owner.as_str()), agent.id.as_str());
        assert!(trigger.failed_input.contains("\"path\":\"Cargo.toml\""));
        assert!(trigger.later_input.contains("\"path\":\"Cargo.toml\""));
        let session_message::Info::Assistant(assistant) =
            workspace.store.latest(id, "assistant").unwrap().unwrap()
        else {
            panic!("expected the tool owner")
        };
        let session_message::AssistantContent::Tool(tool) = assistant.content.last().unwrap()
        else {
            panic!("expected a read result")
        };
        let event = Event::from_tool(id, agent.id.as_str().unwrap(), tool).unwrap();
        let mut sibling = event.clone();
        let other = directory.parent().unwrap().join("ai/Cargo.toml");
        assert!(other.is_file());
        sibling.paths = vec![other.to_str().unwrap().into()];
        let mut external = event.clone();
        let path = roots.data.join("Cargo.toml");
        std::fs::copy(directory.join("Cargo.toml"), &path).unwrap();
        external.paths = vec![path.to_str().unwrap().into()];
        let events = workspace.scoped_events(&[event, sibling, external]).await;
        local
            .cleanup(id.clone(), Err(Error::Interrupted(InterruptReason::User)))
            .await
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].paths, ["apps/core/Cargo.toml"]);
        assert_eq!(events[1].paths, ["apps/ai/Cargo.toml"]);
        let path = trigger.path.unwrap();
        assert_eq!(path, "apps/core/Cargo.toml");
        assert!(events[0].touches(&path));
        assert!(!events[1].touches(&path));
    }
}
