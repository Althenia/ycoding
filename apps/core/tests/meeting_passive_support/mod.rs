use super::Root;
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf, sync::Arc, time::Duration};
use ycoding_core::{
    exec,
    meeting::{
        config::MeetingConfig,
        participant::Coordinator,
        runtime::{HEARTBEAT_TIMEOUT, MeetingRuntime, RuntimeOptions},
        sources::{Minutes, Project},
        store::MeetingDatabase,
    },
    resources::{
        agent, attachment_store,
        config::{Configuration, LoadOptions, Roots},
        credential,
        domain_state::DomainState,
        mcp::{Service, client::Hooks},
        model, tool_output_store,
    },
    session::{
        run_coordinator,
        runner::{Clock, Local, Services, WallClock},
        store::Service as Sessions,
    },
    tools::{
        builtin::{filesystem::Paths, mcp::McpTools},
        context::policy::LeafPolicy,
        policy::{Authority, permissions::Permissions},
        registry::Registry,
    },
};
use ycoding_schema::{permission, session};
use ycoding_store::Store;

#[path = "../session_support/guardrails.rs"]
mod guardrails;
#[path = "../session_support/mod.rs"]
mod support;

pub struct World {
    pub meeting: Arc<Coordinator>,
    pub service: Arc<Service>,
    pub config: Configuration,
    pub session: session::Info,
    pub paths: Arc<Paths>,
    pub home: PathBuf,
    policy: Arc<LeafPolicy>,
    runner: Local,
    execution: run_coordinator::Coordinator,
    store: Store,
    credentials: credential::Service,
    tools: McpTools,
    root: Root,
}

async fn coordinator(root: &Root, credentials: &credential::Service) -> Arc<Coordinator> {
    let directory = root.0.join("meeting");
    let database = MeetingDatabase::open(&directory.join("meetings.redb")).unwrap();
    let runtime = MeetingRuntime::new(RuntimeOptions {
        directory: directory.clone(),
        database,
        config: MeetingConfig::defaults().unwrap(),
        create_session: Arc::new(|_, _| Box::pin(async { Ok("ses_analysis".to_owned()) })),
        provider_factory: Some(Arc::new(|_| {
            panic!("unexpected second transcription route")
        })),
        heartbeat_timeout: HEARTBEAT_TIMEOUT,
        generate: Some(Arc::new(|_, _| panic!("capture must not request analysis"))),
        mcp: None,
    })
    .await
    .unwrap();
    Coordinator::new(runtime, directory, credentials.clone()).await
}

impl World {
    pub async fn new(deny: Option<&'static str>) -> Self {
        Self::open(deny, None).await
    }

    pub async fn media(source: PathBuf) -> Self {
        assert!(source.is_absolute() && source.join("yminutes/mcp_server.py").is_file());
        Self::open(None, Some(source)).await
    }

    async fn open(deny: Option<&'static str>, source: Option<PathBuf>) -> Self {
        let root = Root::new();
        let roots = Roots::development(&root.0).unwrap();
        let directory = root.0.join("project");
        let home = root.0.join("evidence");
        fs::create_dir(&directory).unwrap();
        fs::create_dir(&home).unwrap();
        let server = PathBuf::from(
            env::var("YCODING_TEST_YMINUTES_PROJECT")
                .expect("Set YCODING_TEST_YMINUTES_PROJECT to the local frozen YMinutes checkout"),
        );
        assert!(server.is_absolute() && server.join("tests/test_live.py").is_file());
        let support =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/meeting_passive_support");
        let python_path = match source {
            Some(source) => env::join_paths([support.join("media_probe"), source]).unwrap(),
            None => support.into_os_string(),
        };
        let env = json!({
            "HOME":root.0,"TMPDIR":root.0,"PATH":env::var("PATH").unwrap(),
            "PYTHONPATH":python_path.to_str().unwrap(),
            "PYTHONDONTWRITEBYTECODE":"1", "YCODING_TEST_YMINUTES_PROJECT":server,
            "UV_PROJECT_ENVIRONMENT":env::var("UV_PROJECT_ENVIRONMENT").unwrap(),
            "UV_CACHE_DIR":env::var("UV_CACHE_DIR").unwrap(),"UV_PYTHON":env::var("UV_PYTHON").unwrap(),
            "UV_OFFLINE":"1","YMINUTES_HOME":home,"YMINUTES_LIMITS":"{\"providers\":[]}"
        });
        let settings = json!({"mcp":{"servers":{"yminutes":{"type":"local","codemode":false,
            "command":["uv","run","--frozen","--project",server,"yminutes","mcp"], "environment":env
        }}}});
        let config = Configuration::load(LoadOptions {
            directory: directory.clone(),
            roots: roots.clone(),
            project: false,
            file: None,
            content: Some(settings.to_string()),
            env: Default::default(),
        })
        .unwrap();
        assert!(config.diagnostics.is_empty());
        let service = Arc::new(
            Service::new(
                &config.entries,
                directory.clone(),
                "test".into(),
                Default::default(),
                Hooks::default(),
            )
            .unwrap(),
        );
        let store = support::store();
        let sid = session::Id::new("ses_meeting").unwrap();
        let mut row = support::record("ses_meeting");
        row.directory = directory.to_str().unwrap().into();
        row.agent = Some("build".into());
        store
            .submit(move |tx| ycoding_store::session::SessionTable::insert(tx, &row))
            .unwrap()
            .await
            .unwrap();
        let sessions = Sessions::new(store.client());
        let session = sessions.get_async(&sid).await.unwrap().unwrap();
        let credentials = credential::Service::new(store.client());
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(move |_| {
                let mut rules = agent::empty("build".into()).permissions;
                if let Some(action) = deny {
                    rules.push(permission::Rule {
                        action: action.into(),
                        resource: "*".into(),
                        effect: permission::Effect("deny".into()),
                    });
                }
                Some(("build".into(), rules))
            }),
        };
        let policy = Arc::new(LeafPolicy {
            permissions: Permissions::new(
                authority,
                session.project_id.clone(),
                Arc::new(|_| Ok(())),
            ),
            guardrails: guardrails::guardrails(&store),
        });
        let registry = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(|a, b| a.cmp(b)),
        ));
        let tools = McpTools::start(
            service.clone(),
            registry.clone(),
            policy.clone(),
            None,
            None,
        );
        let mut ready = tools.readiness();
        exec::timeout(Duration::from_secs(30), async {
            while !*ready.borrow_and_update() {
                ready.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(
            registry.mcp_tools(&[]).len(),
            12,
            "YMinutes must register all twelve tools"
        );
        let clock = Arc::new(WallClock);
        let runner = Local::new(Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            snapshots: None,
            store: sessions,
            events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: session.location.clone(),
            models: Arc::new(model::Resolver::new(Default::default())),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credentials.clone(),
            tools: registry,
            attachments: Arc::new(
                attachment_store::Store::new(root.0.join("attachments")).unwrap(),
            ),
            instructions: Vec::new(),
            analysis: None,
            clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(
                ycoding_ai::route::Executor::http_client().unwrap(),
            )),
            compaction: Default::default(),
            guardrails: policy.guardrails.clone(),
            helpers: Default::default(),
            skill_resolver: None,
            configuration: None,
            image_analyzer: None,
            extensions: Vec::new(),
            session_tools: None,
            claude: None,
            auth: None,
        });
        let execution = run_coordinator::Coordinator::new(Arc::new(runner.clone()));
        let meeting = coordinator(&root, &credentials).await;
        let paths = Arc::new(Paths {
            directory,
            data: roots.data,
            git: Arc::new(ycoding_core::platform::git::Service::new(1024 * 1024)),
        });
        Self {
            meeting,
            service,
            config,
            session,
            paths,
            home,
            policy,
            runner,
            execution,
            store,
            credentials,
            tools,
            root,
        }
    }

    pub fn minutes(&self) -> Minutes<'_> {
        Minutes {
            project: Project {
                session: &self.session,
                runner: &self.runner,
                policy: (*self.policy).clone(),
                paths: self.paths.clone(),
                current: &|| true,
            },
            coordinator: &self.execution,
            config: &self.config,
            registry: &self.service,
        }
    }

    pub fn calls(&self, name: &str) -> Vec<Value> {
        let log = self.home.join("effects.jsonl");
        if !log.exists() {
            return Vec::new();
        }
        fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row[0] == name)
            .map(|row| row[1].clone())
            .collect()
    }

    pub fn sample(&self) {
        let path = &self.paths.directory;
        assert!(
            std::process::Command::new("ffmpeg")
                .current_dir(path)
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=250:duration=2",
                    "sample.wav"
                ])
                .status()
                .unwrap()
                .success()
        );
        fs::write(path.join("replay.jsonl"),concat!(
            r#"{"type":"speech","track":"remote","start_ms":20,"end_ms":400,"text":"ไม่บังคับ data_date","translated_text":"data_date is not required","translation_language":"en","languages":["th","en"],"precision":"segment","provenance":{"method":"input_transcription"}}"#, "\n",
            r#"{"type":"gap","kind":"lost","start_ms":420,"end_ms":600}"#, "\n",
            r#"{"type":"speech","track":"remote","start_ms":650,"end_ms":900,"text":"unfinished","final":false,"precision":"segment","provenance":{"method":"input_transcription"}}"#, "\n"
        )).unwrap();
    }

    pub async fn restart(&mut self) {
        self.meeting.shutdown().await.unwrap();
        self.meeting.runtime().close().await.unwrap();
        self.meeting = coordinator(&self.root, &self.credentials).await;
    }

    pub async fn reconnect(&self) {
        self.service.connect("yminutes").await.unwrap();
        exec::timeout(Duration::from_secs(10), async {
            while self
                .runner
                .native_mcp_tools(&self.session)
                .unwrap()
                .entries
                .len()
                != 12
            {
                exec::yield_now().await;
            }
        })
        .await
        .expect("YMinutes tools did not re-register");
    }

    pub async fn finish(self) {
        self.meeting.shutdown().await.unwrap();
        self.meeting.runtime().close().await.unwrap();
        self.tools.stop().await.unwrap();
        self.service.shutdown().await.unwrap();
        self.execution.shutdown().await.unwrap();
        self.credentials.shutdown().await.unwrap();
        self.store.shutdown().unwrap();
    }
}
