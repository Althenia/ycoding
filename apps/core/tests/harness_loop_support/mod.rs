#![allow(dead_code)]

use super::flow::{self, Root, admit, file_store, local, record, server};
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    event_feed::Feed,
    harness::{
        Ceiling, Engine, FileVersions, MemoryExperiences, Mode, Parts, Settings, Version, Versions,
    },
    resources::{
        agent,
        domain_state::DomainState,
        memory::{self, Scope},
    },
    session::{
        harness_events::Emitter,
        harness_probe, harness_proposer,
        helper_generation::{Dependencies, Generate, Generation, Request},
        run_coordinator::Coordinator,
        runner::{WallClock, harness_hooks::Hooks},
        store::Service as Sessions,
    },
    tools::{
        policy::{Authority, Publisher, helper::Role, permissions::Permissions},
        registry::{DynamicTool, Options, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, parse_json, project_id::ProjectId, session,
    stringify_json,
};
use ycoding_store::Store;

const SETTLED: &str = "\"@settled\"";

fn settled_ids(user: &str) -> String {
    let JsonValue::Object(message) = parse_json(user).unwrap() else {
        panic!("the reflection input is not an object: {user}")
    };
    let Some(JsonValue::Array(items)) = message.get(&"evidence".into()) else {
        panic!("the reflection input has no evidence ids: {user}")
    };
    let ids = items
        .iter()
        .map(|item| match item {
            JsonValue::Object(item) => item.get(&"id".into()).cloned().unwrap(),
            other => panic!("evidence entry is not an object: {other:?}"),
        })
        .collect();
    stringify_json(&JsonValue::Array(ids))
}

pub struct Verdict {
    pub keep: Vec<bool>,
    pub better: &'static str,
    pub observation: &'static str,
}

#[derive(Default)]
pub struct Fake {
    proposals: Mutex<VecDeque<String>>,
    verdicts: Mutex<VecDeque<Verdict>>,
    reflections: Mutex<VecDeque<String>>,
    probes: Mutex<VecDeque<Option<String>>>,
    sources: Mutex<Vec<&'static str>>,
    violations: Mutex<Vec<String>>,
    #[allow(clippy::type_complexity)]
    watch: Mutex<Option<Box<dyn Fn(&'static str) -> Option<String> + Send + Sync>>>,
}

impl Fake {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn propose(&self, edits: &[(&str, &str, &str)]) {
        let candidates = edits
            .iter()
            .map(|(component, key, content)| {
                format!(
                    r#"{{"edits":[{{"component":"{component}","key":"{key}","op":"set","content":"{content}","rationale":"the baseline reply skipped verification"}}]}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        self.proposal_reply(format!(r#"{{"candidates":[{candidates}]}}"#));
    }

    pub fn proposal_reply(&self, reply: impl Into<String>) {
        self.proposals.lock().unwrap().push_back(reply.into());
    }

    pub fn verdict(&self, verdict: Verdict) {
        self.verdicts.lock().unwrap().push_back(verdict);
    }

    pub fn reflect(&self, cue: &str, lesson: &str) {
        self.reflect_citing(cue, lesson, SETTLED);
    }

    pub fn reflect_citing(&self, cue: &str, lesson: &str, evidence: &str) {
        self.reflections.lock().unwrap().push_back(format!(
            r#"{{"experiences":[{{"strategy":"success","cue":"{cue}","lesson":"{lesson}","evidence":{evidence},"confidence":0.9}}]}}"#
        ));
    }

    pub fn probe_replies(&self, replies: &[Option<&str>]) {
        self.probes
            .lock()
            .unwrap()
            .extend(replies.iter().map(|reply| reply.map(str::to_owned)));
    }

    pub fn on_call(&self, check: impl Fn(&'static str) -> Option<String> + Send + Sync + 'static) {
        *self.watch.lock().unwrap() = Some(Box::new(check));
    }

    pub fn sources(&self) -> Vec<&'static str> {
        self.sources.lock().unwrap().clone()
    }

    pub fn violations(&self) -> Vec<String> {
        self.violations.lock().unwrap().clone()
    }
}

fn string(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(object) => match object.get(&key.into())? {
            JsonValue::String(text) => text.to_utf8().ok(),
            _ => None,
        },
        _ => None,
    }
}

pub fn array(value: &JsonValue, key: &str) -> Vec<JsonValue> {
    match value {
        JsonValue::Object(object) => match object.get(&key.into()) {
            Some(JsonValue::Array(items)) => items.to_vec(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn compose_reply(user: &str, verdict: &Verdict) -> String {
    let message = parse_json(user).unwrap();
    let verdicts = array(&message, "candidates")
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let id = string(candidate, "id").unwrap();
            let better = if verdict.better.is_empty() {
                String::new()
            } else {
                format!(r#""{}""#, verdict.better)
            };
            format!(
                r#"{{"candidate":"{id}","edit":0,"keep":{},"better":[{better}],"observation":"{}","reason":"judged not better"}}"#,
                verdict.keep.get(index).copied().unwrap_or(false),
                verdict.observation
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"verdicts":[{verdicts}]}}"#)
}

impl Generate for Fake {
    fn resolves(&self, _: &session::Info, _: Role, _: &ycoding_schema::agent::Info) -> bool {
        true
    }

    fn generate<'a>(&'a self, request: Request<'a>) -> Generation<'a> {
        let source = request.source;
        let locked = request.agent.permissions.len() == 1
            && stringify_json(&request.agent.permissions[0].encode())
                .contains(r#""effect":"deny""#);
        let mut violations = Vec::new();
        if !locked {
            violations.push(format!(
                "{source}: permissions are not the deny-all lockdown"
            ));
        }
        if let Some(check) = self.watch.lock().unwrap().as_ref() {
            violations.extend(check(source));
        }
        self.violations.lock().unwrap().extend(violations);
        self.sources.lock().unwrap().push(source);
        let reply = match source {
            "harness-probe" => self
                .probes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Some("plan".into())),
            "harness-propose" => Some(
                self.proposals
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| r#"{"candidates":[]}"#.into()),
            ),
            "harness-compose" => Some(self.verdicts.lock().unwrap().pop_front().map_or_else(
                || r#"{"verdicts":[]}"#.into(),
                |v| compose_reply(&request.user, &v),
            )),
            "harness-reflect" => Some(
                self.reflections
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| r#"{"experiences":[]}"#.into())
                    .replace(SETTLED, &settled_ids(&request.user)),
            ),
            other => panic!("unexpected helper source {other}"),
        };
        Box::pin(async move { reply })
    }
}

pub fn ceiling() -> Ceiling {
    let named = ["item", "verify", "read"]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    Ceiling {
        skills: named.clone(),
        agents: named.clone(),
        plugins: named.clone(),
        scripts: named,
        max_item_bytes: 4096,
        max_items: 32,
    }
}

pub fn tools_with_counter(marker: PathBuf, counter: Arc<AtomicUsize>) -> Arc<Registry> {
    let registry = flow::registry();
    let echo_marker = marker;
    let tools: Vec<(String, Arc<dyn ycoding_core::tools::registry::Tool>)> = vec![
        (
            "echo".into(),
            Arc::new(DynamicTool::new(
                "Echo input and record the call",
                parse_json(r#"{"type":"object"}"#).unwrap(),
                None,
                None,
                move |input, context| {
                    let marker = echo_marker.clone();
                    Box::pin(async move {
                        use std::io::Write;
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(marker)
                            .unwrap();
                        writeln!(
                            file,
                            "{}",
                            context.assistant().unwrap().call_id.to_utf8().unwrap()
                        )
                        .unwrap();
                        Ok(ycoding_ai::llm::ToolOutput {
                            structured: input,
                            content: Vec::new(),
                        })
                    })
                },
            )),
        ),
        (
            "count".into(),
            Arc::new(DynamicTool::new(
                "Count executions",
                parse_json(r#"{"type":"object"}"#).unwrap(),
                None,
                None,
                move |input, _| {
                    let counter = counter.clone();
                    Box::pin(async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Ok(ycoding_ai::llm::ToolOutput {
                            structured: input,
                            content: Vec::new(),
                        })
                    })
                },
            )),
        ),
    ];
    std::mem::forget(registry.register(tools, Options::direct()).unwrap());
    registry
}

pub struct Rig {
    pub store: Store,
    pub sessions: Sessions,
    pub memory: Arc<memory::Service>,
    pub fake: Arc<Fake>,
    pub scratch: Root,
    pub versions: PathBuf,
    pub workspace: PathBuf,
    pub requests: async_channel::Receiver<JsonValue>,
    pub coordinator: Coordinator,
    _root: Root,
    server: ycoding_core::exec::TaskHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Rig {
    pub async fn new(
        fake: Arc<Fake>,
        replies: Vec<&'static str>,
        tools: impl FnOnce(&Path, &ycoding_store::Client) -> Arc<Registry>,
    ) -> Self {
        let root = Root::new();
        let scratch = Root::new();
        let store = file_store(&root);
        let client = store.client();
        let sessions = Sessions::new(client.clone());
        let workspace = scratch.0.join("workspace");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();
        let versions = scratch.0.join("versions");
        let memory = Arc::new(
            memory::Service::new(memory::Options {
                directory: workspace.clone(),
                home: scratch.0.clone(),
                data: scratch.0.join("data"),
                repository: Some(memory::Repository {
                    directory: workspace.clone(),
                    common_directory: workspace.join(".git"),
                    worktrees: vec![workspace.clone()],
                }),
                limits: memory::Limits::default(),
            })
            .unwrap(),
        );
        let publisher: Publisher = Arc::new(|_| Ok(()));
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
        let dependencies = Dependencies {
            store: sessions.clone(),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            generate: fake.clone(),
            memory: memory.clone(),
            permissions,
            feed: Feed::attach(&client),
            location: ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/project"}"#).unwrap(),
            )
            .unwrap(),
        };
        let engine = Engine::new(
            Settings {
                mode: Mode::Parallel,
                steps: 2,
                recall_limit: 5,
                ..Settings::default()
            },
            Parts {
                proposer: Arc::new(harness_proposer::Service::new(dependencies.clone())),
                prober: Arc::new(harness_probe::Service::new(
                    dependencies,
                    Arc::new(WallClock),
                )),
                versions: Arc::new(FileVersions::new(&versions)),
                experiences: Arc::new(MemoryExperiences::new(memory.clone(), Scope::Repository)),
                events: Arc::new(Emitter::spawn(sessions.clone(), Arc::new(WallClock))),
            },
        )
        .with_composition_verification()
        .with_comparison_directory(scratch.0.join("comparisons"));
        let (endpoint, requests, server) = server(replies).await;
        let runner = local(&store, &endpoint, tools(&scratch.0, &client));
        assert!(runner.install_harness(Hooks {
            controller: Arc::new(engine),
            ceiling: ceiling(),
        }));
        Self {
            coordinator: Coordinator::new(Arc::new(runner)),
            store,
            sessions,
            memory,
            fake,
            scratch,
            versions,
            workspace,
            requests,
            _root: root,
            server,
        }
    }

    pub async fn run(&self, id: &str, name: &str, text: &str) {
        admit(&self.sessions, id, name, text, "steer").await;
        ycoding_core::exec::timeout(
            Duration::from_secs(20),
            self.coordinator.run(&session::Id::new(id).unwrap()),
        )
        .await
        .expect("the run did not settle")
        .unwrap();
    }

    pub fn provider_requests(&mut self) -> Vec<JsonValue> {
        std::iter::from_fn(|| self.requests.try_recv().ok()).collect()
    }

    pub fn events(&self, id: &str) -> Vec<(String, JsonValue)> {
        let prefix = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&id.into())]);
        self.store
            .client()
            .snapshot()
            .unwrap()
            .index_range::<ycoding_store::session::EventTable>(
                "event_aggregate_seq_idx",
                ycoding_store::IndexQuery {
                    lower: std::ops::Bound::Unbounded,
                    upper: std::ops::Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: ycoding_store::IndexOrder::Ascending,
                    after: None,
                    limit: 1000,
                },
            )
            .unwrap()
            .into_iter()
            .map(|event| {
                (
                    event.record.type_.as_str().unwrap().to_string(),
                    event.record.data,
                )
            })
            .filter(|(kind, _)| kind.starts_with("session.harness."))
            .collect()
    }

    pub async fn settled_events(&self, id: &str) -> Vec<(String, JsonValue)> {
        let mut previous = self.events(id);
        for _ in 0..50 {
            ycoding_core::exec::sleep(Duration::from_millis(100)).await;
            let current = self.events(id);
            if !current.is_empty() && current.len() == previous.len() {
                return current;
            }
            previous = current;
        }
        previous
    }

    pub async fn current_version(&self) -> Version {
        FileVersions::new(&self.versions).current().await.unwrap()
    }

    pub fn experiences(&self) -> Vec<(String, String)> {
        self.memory
            .list(Scope::Repository, Some(100), None)
            .unwrap()
            .concepts
            .into_iter()
            .filter(|concept| concept.id.starts_with("experiences/"))
            .map(|concept| {
                let content = self
                    .memory
                    .read(Scope::Repository, &concept.id)
                    .unwrap()
                    .content;
                (concept.id, content)
            })
            .collect()
    }

    pub async fn supervise(&self) {
        use ycoding_store::{
            coordination::{Group, GroupTable, Member, MemberTable},
            session::{Document, SessionTable, Task, TaskTable},
        };
        self.store
            .submit(|tx| {
                SessionTable::insert(tx, &record("ses_master"))?;
                GroupTable::insert(
                    tx,
                    &Group {
                        id: "cgrp_supervising".into(),
                        name: "Supervising".into(),
                        revision: 1,
                        master_session_id: "ses_master".into(),
                        concurrency: None,
                        delegated_decisions: None,
                        time_created: 1,
                        time_updated: 1,
                        outcome: None,
                    },
                )?;
                MemberTable::insert(
                    tx,
                    &Member {
                        group_id: "cgrp_supervising".into(),
                        session_id: "ses_two".into(),
                        owner_session_id: Some("ses_one".into()),
                    },
                )?;
                TaskTable::put(
                    tx,
                    &Task {
                        session_id: "ses_one".into(),
                        parent_id: "ses_master".into(),
                        parent_assistant_message_id: Some("msg_parent".into()),
                        tool_call_id: Some("call_ses_one".into()),
                        source: Some(
                            ycoding_store::session::Document::from_domain(
                                &ycoding_schema::tool_invocation::Source::Assistant(
                                    ycoding_schema::tool_invocation::AssistantSource {
                                        message_id: ycoding_schema::session_message::Id::new(
                                            "msg_parent",
                                        )
                                        .unwrap(),
                                        call_id: "call_ses_one".into(),
                                    },
                                ),
                            )
                            .unwrap(),
                        ),
                        invocation_id: Some("call_ses_one".into()),
                        input_id: "msg_input_ses_one".into(),
                        description: "Work".into(),
                        agent: "build".into(),
                        model: Document::new(
                            parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
                        )
                        .unwrap(),
                        prompt_digest: "0".repeat(64).as_str().into(),
                        background: 1,
                        delivery: "steer".into(),
                        state: "running".into(),
                        progress: None,
                        progress_time: None,
                        question_id: None,
                        question: None,
                        question_data: None,
                        question_time: None,
                        usage_anchor: None,
                        attempt_started: 0,
                        owner_pid: None,
                        owner_started: None,
                        revision: 1,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }
}

pub fn system_text(body: &JsonValue) -> String {
    array(body, "messages")
        .iter()
        .filter(|message| {
            matches!(
                string(message, "role").as_deref(),
                Some("system" | "developer")
            )
        })
        .flat_map(|message| match message {
            JsonValue::Object(object) => match object.get(&"content".into()) {
                Some(JsonValue::String(text)) => vec![text.to_utf8().unwrap()],
                Some(JsonValue::Array(parts)) => parts
                    .iter()
                    .filter_map(|part| string(part, "text"))
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn text(value: &JsonValue, key: &str) -> Option<String> {
    string(value, key)
}

pub fn number(value: &JsonValue, key: &str) -> Option<f64> {
    match value {
        JsonValue::Object(object) => match object.get(&key.into())? {
            JsonValue::Number(number) => Some(*number),
            _ => None,
        },
        _ => None,
    }
}

pub fn listing(directory: &Path) -> Vec<(String, u64)> {
    fn walk(root: &Path, directory: &Path, found: &mut Vec<(String, u64)>) {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            let path = entry.path();
            let metadata = entry.metadata().unwrap();
            found.push((
                path.strip_prefix(root).unwrap().display().to_string(),
                if metadata.is_dir() { 0 } else { metadata.len() },
            ));
            if metadata.is_dir() {
                walk(root, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(directory, directory, &mut found);
    found.sort();
    found
}
