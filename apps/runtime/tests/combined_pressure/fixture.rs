mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

use super::{ARCHIVE, PARENT, PULSE, ROOT, checkpoint, now, production_owner, support};
use std::{collections::BTreeMap, path::Path, process::Command, time::Duration};
use ycoding_core::{
    exec,
    resources::{catalog::models_dev, config},
    session::orchestration::{LaunchInput, Prepared},
    ycoding_schema::{
        DomainDecode, JsonObject, JsonValue, model, parse_json, session, tool_invocation,
    },
    ycoding_store::{Client, Metadata, Options, Store, native, project, session::SessionTable},
};
use ycoding_runtime::{Core, Production};

const MODELS: &str = r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"gpt-runtime":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#;
const KEY: &str = "synthetic-combined-pressure";
const PHASE: &str = "YCODING_TEST_COMBINED_PRESSURE_PHASE";
pub const CRASH: i32 = 81;
pub const SUGGESTION: &str = "Review the pressure results";

pub fn run() {
    let soak = std::env::var("YCODING_PRESSURE_SECONDS")
        .ok()
        .map(|value| value.parse::<u64>().unwrap())
        .unwrap_or(0);
    if let Ok(phase) = std::env::var(PHASE) {
        let path = std::env::current_dir().unwrap();
        assert!(
            path.starts_with(
                Path::new(env!("CARGO_TARGET_TMPDIR"))
                    .canonicalize()
                    .unwrap()
            )
        );
        assert_eq!(std::env::var("OPENAI_API_KEY").unwrap(), KEY);
        let pool = exec::CorePool::new(3).unwrap();
        exec::CorePool::install_global(pool.clone());
        let (retire, retired) = std::sync::mpsc::sync_channel(1);
        production_owner::run(move |host| {
            Box::pin(async move {
                exec::timeout(
                    Duration::from_secs(if soak == 0 { 90 } else { soak + 180 }),
                    async {
                        let provider = Provider::start(phase == "recover", 0).await;
                        let (store, core) =
                            boot(host, &path, &provider.endpoint, phase == "recover").await;
                        match phase.as_str() {
                            "pressure" => {
                                super::exercise(&store, &core, provider).await;
                            }
                            "recover" | "soak" => {
                                if phase == "soak" {
                                    super::soak(
                                        &store,
                                        &core,
                                        &provider,
                                        Duration::from_secs(soak),
                                    )
                                    .await;
                                    core.shutdown().await.unwrap();
                                } else {
                                    super::recover(&store, &core).await;
                                }
                                assert!(provider.started.is_empty(), "provider replay on restart");
                                provider.stop.send(()).unwrap();
                                provider.server.await.unwrap();
                                assert!(
                                    provider.started.is_empty(),
                                    "late provider replay on restart"
                                );
                                retire.send(store).unwrap();
                            }
                            _ => panic!("unknown pressure phase"),
                        }
                    },
                )
                .await
                .expect("combined pressure watchdog expired");
            })
        });
        exec::CorePool::clear_global();
        pool.shutdown();
        let active = retired.try_recv().unwrap().active_snapshots();
        assert_eq!(active, 0, "snapshot survived runtime shutdown");
        eprintln!("retired_active_snapshots={active}");
        return;
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "pressure-{}-{}",
        std::process::id(),
        now()
    ));
    std::fs::create_dir(&path).unwrap();
    let path = path.canonicalize().unwrap();
    for dir in ["home", "config", "data", "state", "cache", "tmp", "project"] {
        std::fs::create_dir(path.join(dir)).unwrap();
    }
    let phases: &[(&str, i32)] = if soak > 0 {
        &[("soak", 0)]
    } else {
        &[("pressure", CRASH), ("recover", 0)]
    };
    for &(phase, code) in phases {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for key in [
            "PATH",
            "SHELL",
            "LANG",
            "TZ",
            "SystemRoot",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
            "DYLD_FALLBACK_FRAMEWORK_PATH",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let status = child_output::status(
            command
                .current_dir(&path)
                .env("HOME", path.join("home"))
                .env("USERPROFILE", path.join("home"))
                .env("XDG_CONFIG_HOME", path.join("config"))
                .env("XDG_STATE_HOME", path.join("state"))
                .env("XDG_DATA_HOME", path.join("data"))
                .env("XDG_CACHE_HOME", path.join("cache"))
                .env("TMPDIR", path.join("tmp"))
                .env("OPENAI_API_KEY", KEY)
                .env(PHASE, phase)
                .env("YCODING_PRESSURE_SECONDS", soak.to_string())
                .args([
                    "combined_pressure",
                    "--exact",
                    "--nocapture",
                    "--test-threads=1",
                ]),
            None,
        )
        .unwrap();
        assert_eq!(status.code(), Some(code), "{phase} failed");
    }
    std::fs::remove_dir_all(path).unwrap();
}

async fn boot(
    host: &production_owner::Host,
    path: &Path,
    endpoint: &str,
    recovery: bool,
) -> (Client, Core) {
    let roots = config::Roots::development(path).unwrap();
    roots.initialize().unwrap();
    let directory = path.join("project");
    std::fs::write(directory.join("ycoding.json"), format!(r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}}}}"#)).unwrap();
    let catalog = native::catalog(native::DatabaseKind::Core);
    let file = path.join("pressure.redb");
    let store = host.retain(
        if recovery {
            Store::open(file, Options::core(), catalog).unwrap()
        } else {
            Store::initialize(file, Options::core(), catalog, Metadata::new([72; 16], 1)).unwrap()
        },
        None,
    );
    if !recovery {
        let placement = directory.to_str().unwrap().to_owned();
        store
            .submit(move |tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: "prj_one".into(),
                        worktree: placement.as_str().into(),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: now(),
                        time_updated: now(),
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )?;
                for name in [ARCHIVE, PARENT, ROOT, PULSE] {
                    let mut row = support::record(name);
                    row.directory = placement.as_str().into();
                    row.time_created = now();
                    row.time_updated = now();
                    SessionTable::insert(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        checkpoint::session(&store, ARCHIVE);
    }
    let core = Core::production(
        &host.owner,
        store.clone(),
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory,
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([("OPENAI_API_KEY".into(), KEY.into())]),
            },
            catalog: models_dev::Options {
                source: endpoint.into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    (store, core)
}

type Chunk = Result<axum::body::Bytes, std::convert::Infallible>;
pub type Stream = async_channel::Sender<Chunk>;
pub struct Provider {
    endpoint: String,
    pub started: async_channel::Receiver<Option<(String, String, Stream)>>,
    stop: futures_channel::oneshot::Sender<()>,
    server: exec::TaskHandle<()>,
}

impl Provider {
    pub async fn start(recovery: bool, port: u16) -> Self {
        let listener = compio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (send, started) = async_channel::bounded(8);
        let router = axum::Router::new().fallback(
            move |method: axum::http::Method,
                  uri: axum::http::Uri,
                  headers: axum::http::HeaderMap,
                  body: axum::body::Bytes| {
                let send = send.clone();
                async move {
                    let session = headers
                        .get("x-ycoding-session")
                        .and_then(|id| id.to_str().ok());
                    let authorized = headers
                        .get("authorization")
                        .is_some_and(|value| value == &format!("Bearer {KEY}"));
                    let valid = !recovery
                        && authorized
                        && method == axum::http::Method::POST
                        && uri.path() == "/chat/completions"
                        && uri.query().is_none();
                    let (true, Some(session), Ok(body)) =
                        (valid, session, std::str::from_utf8(&body))
                    else {
                        eprintln!(
                            "provider rejected: recovery={recovery} authorized={authorized} post={} chat={} query={} session={} utf8={}",
                            method == axum::http::Method::POST,
                            uri.path() == "/chat/completions",
                            uri.query().is_some(),
                            session.is_some(),
                            std::str::from_utf8(&body).is_ok(),
                        );
                        send.send(None).await.unwrap();
                        return axum::http::Response::builder()
                            .status(400)
                            .body(axum::body::Body::empty())
                            .unwrap();
                    };
                    let (sender, receiver) = async_channel::bounded::<Chunk>(8);
                    send.send(Some((session.to_owned(), body.to_owned(), sender)))
                        .await
                        .unwrap();
                    axum::http::Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from_stream(receiver))
                        .unwrap()
                }
            },
        );
        let (stop, stopped) = futures_channel::oneshot::channel();
        let server = exec::spawn_local(async move {
            cyper_axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            endpoint,
            started,
            stop,
            server,
        }
    }

    async fn request(&self, session: &str, marker: &str) -> (JsonObject, Stream) {
        let (actual, body, sender) = exec::timeout(Duration::from_secs(15), self.started.recv())
            .await
            .unwrap_or_else(|_| panic!("missing provider request for {marker}"))
            .unwrap()
            .expect("expected authenticated POST /chat/completions without query");
        assert_eq!(actual, session);
        assert!(
            body.contains(marker),
            "unexpected request instead of {marker}"
        );
        let JsonValue::Object(body) = parse_json(&body).unwrap() else {
            panic!("expected chat request")
        };
        assert_eq!(body.get(&"stream".into()), Some(&JsonValue::Bool(true)));
        assert_eq!(
            body.get(&"model".into()),
            Some(&JsonValue::String("gpt-runtime".into()))
        );
        (body, sender)
    }

    pub async fn next(&self, session: &str, marker: &str) -> Stream {
        let (body, sender) = self.request(session, marker).await;
        assert!(
            matches!(body.get(&"tools".into()), Some(JsonValue::Array(tools)) if !tools.is_empty())
        );
        sender
    }

    pub async fn close(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap();
        assert!(self.started.is_empty(), "unexpected provider call");
    }

    pub async fn turn(&self, session: &str, marker: &str) {
        let first = self.next(session, marker).await;
        let tool = r#"data: {"id":"call","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"read_note","type":"function","function":{"name":"read","arguments":"{\"path\":\"note.txt\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#;
        first
            .send(Ok(format!("{tool}\n\ndata: [DONE]\n\n").into()))
            .await
            .unwrap();
        drop(first);
        let (body, response) = self.request(session, "synthetic-tool-result").await;
        assert!(
            ycoding_core::ycoding_schema::stringify_json(&JsonValue::Object(body)).contains(marker)
        );
        for part in 0..super::ROUNDS {
            delta(&response, part).await;
            exec::sleep(Duration::from_millis(80)).await;
        }
        finish(response).await;
        let (helper, body, summary) = exec::timeout(Duration::from_secs(15), self.started.recv())
            .await
            .unwrap()
            .unwrap()
            .expect("missing compaction helper");
        assert!(helper.starts_with("ses_compaction_"));
        let JsonValue::Object(request) = parse_json(&body).unwrap() else {
            panic!("invalid helper body")
        };
        assert_eq!(request.get(&"stream".into()), Some(&JsonValue::Bool(true)));
        assert_eq!(
            request.get(&"model".into()),
            Some(&JsonValue::String("gpt-runtime".into()))
        );
        assert!(body.contains("conversation_memory") && body.contains(marker));
        let through = body
            .split_once("message sequences up to and including ")
            .unwrap()
            .1
            .split_once('.')
            .unwrap()
            .0
            .parse::<i64>()
            .unwrap();
        let memory = ycoding_core::session::summary_toon::Memory {
            through_sequence: through,
            objective: marker.into(),
            current_state: "Read note".into(),
            continuation: "Continue".into(),
            in_progress: vec![],
            pending: vec![],
            blocked: vec![],
            decision: vec![],
            skill: vec![],
            requirements: vec![],
            acceptance_criteria: vec![],
            facts: vec![],
            preferences: vec![],
            constraints: vec![],
            completed: vec![],
            unresolved: vec![],
            important_identifiers: vec![],
        };
        let text = ycoding_core::ycoding_schema::stringify_json(&JsonValue::String(
            ycoding_core::session::summary_toon::encode(&memory).into(),
        ));
        finish_with(summary, &text[1..text.len() - 1]).await;
    }

    pub async fn predict(&self) {
        self.prediction_for(ROOT).await;
    }

    pub async fn prediction_for(&self, name: &str) {
        let (body, sender) = self.request(name, name).await;
        assert!(body.get(&"tools".into()).is_none());
        let Some(JsonValue::Array(messages)) = body.get(&"messages".into()) else {
            panic!("missing prediction messages")
        };
        let [JsonValue::Object(system), JsonValue::Object(user)] = messages.as_slice() else {
            panic!("expected a prediction system prompt and user context")
        };
        assert_eq!(
            system.get(&"role".into()),
            Some(&JsonValue::String("system".into()))
        );
        let Some(JsonValue::String(prompt)) = system.get(&"content".into()) else {
            panic!("missing prediction prompt")
        };
        assert_eq!(
            prompt.as_str().unwrap().trim(),
            ycoding_core::session::prediction::SYSTEM.trim()
        );
        assert_eq!(
            user.get(&"role".into()),
            Some(&JsonValue::String("user".into()))
        );
        let Some(JsonValue::String(content)) = user.get(&"content".into()) else {
            panic!("missing prediction context")
        };
        let JsonValue::Object(context) = parse_json(content.as_str().unwrap()).unwrap() else {
            panic!("invalid prediction context")
        };
        let reply = (0..super::ROUNDS).map(delta_text).collect::<String>() + "complete";
        assert_eq!(context.len(), 3);
        assert_eq!(
            context.get(&"user".into()),
            Some(&JsonValue::String(name.into()))
        );
        assert_eq!(
            context.get(&"assistant".into()),
            Some(&JsonValue::String(reply[reply.len() - 4000..].into()))
        );
        assert_eq!(
            context.get(&"memory".into()),
            Some(&JsonValue::Array(vec![]))
        );
        finish_with(sender, SUGGESTION).await;
    }
}

fn delta_text(index: usize) -> String {
    format!("part-{index} {}", "x".repeat(256))
}

pub async fn delta(stream: &Stream, index: usize) {
    let chunk = format!(
        "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{}\"}},\"finish_reason\":null}}]}}\n\n",
        delta_text(index)
    );
    stream.send(Ok(chunk.into())).await.unwrap();
}

pub async fn finish(stream: Stream) {
    finish_with(stream, "complete").await;
}

async fn finish_with(stream: Stream, text: &str) {
    let chunk = format!(
        "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":3,\"completion_tokens\":2}}}}\n\ndata: [DONE]\n\n"
    );
    stream.send(Ok(chunk.into())).await.unwrap();
}

pub async fn launch(core: &Core, name: &str) -> session::Id {
    let parent_id = checkpoint::id(PARENT);
    let guardrails = core
        .locations
        .session_async(&parent_id)
        .await
        .unwrap()
        .1
        .guardrails
        .clone();
    core.orchestration
        .launch(LaunchInput {
            parent_id,
            source: tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                message_id: checkpoint::message_id("msg_parent"),
                call_id: name.into(),
            }),
            invocation_id: name.into(),
            description: name.into(),
            prompt: name.into(),
            depth_limit: 1,
            prepared: Prepared {
                agent: "omoikane".into(),
                caller_permissions: Default::default(),
                model: model::Ref::decode(
                    &parse_json(r#"{"providerID":"openai","id":"gpt-runtime"}"#).unwrap(),
                )
                .unwrap(),
                profile_binding: None,
            },
            guardrails,
        })
        .await
        .unwrap()
        .session_id
}
