include!("tool_fixture.rs");
use std::{fs, sync::Arc};
use ycoding_core::tools::{
    builtin::{read::Read, skill},
    context::{
        Context,
        consumers::{ActiveSkill, ConsumerFuture, ReadInstructions},
    },
};
use ycoding_schema::{schema::AbsolutePath, skill::Info};

#[derive(Default)]
struct Instructions(std::sync::Mutex<Vec<std::path::PathBuf>>);

#[compio::test]
async fn all_skill_sources_and_explicit_active_resource_loads_obey_selection() {
    use served::*;
    use ycoding_core::resources::{config::Entry, mcp::skills as mcp_skills};
    use ycoding_schema::skill::{EmbeddedSource, Source};
    let fixture = ToolFixture::new();
    let info = effect_info(&fixture);
    let mcp_id = mcp_skills::id(&"loopback".into(), &"skill://a/SKILL.md".into());
    for capabilities in [
        serde_json::json!({"skills":{"enabled":false}}),
        serde_json::json!({"skills":{"allow":["effect","report",mcp_id],"deny":["effect"]}}),
    ] {
        let entries = [Entry::Document {
            path: None,
            info: parse_json(
                &serde_json::json!({"skills":[fixture.root],"capabilities":capabilities})
                    .to_string(),
            )
            .unwrap(),
        }];
        let mut catalog = Catalog::from_entries(
            &entries,
            &fixture.root,
            &fixture.root,
            &fixture.root.join("cache"),
        )
        .unwrap();
        for id in ["effect", "ycoding", "report", &mcp_id] {
            let mut embedded = info.clone();
            embedded.id = id.into();
            embedded.name = format!("embedded {id}").into();
            catalog.source(Source::Embedded(EmbeddedSource { skill: embedded }));
        }
        let actual = catalog.list().await.unwrap();
        assert_eq!(
            actual
                .iter()
                .map(|skill| skill.id.as_str().unwrap())
                .collect::<Vec<_>>(),
            if capabilities["skills"]["enabled"] == false {
                vec![]
            } else {
                vec!["report", mcp_id.as_str()]
            }
        );
    }
    let server = Loopback::start().await;
    let service = Arc::new(server.service(fixture.root.clone()));
    let tool = tool(&fixture, catalog(&fixture, vec![info.clone()]), &service);
    let sessions = Sessions::new(fixture.authority.store.client());
    let first = call(&tool, fixture.context(), serde_json::json!({"id":"effect"}))
        .await
        .unwrap();
    record(&sessions, "first", 100, "effect", &first.structured).await;
    let mcp = call(&tool, fixture.context(), serde_json::json!({"id":mcp_id}))
        .await
        .unwrap();
    record(&sessions, "mcp", 101, &mcp_id, &mcp.structured).await;
    let before = sessions.transcript(&fixture.context().session_id).unwrap();
    let mcp_entries = service.skill_catalog().await.unwrap();
    assert_eq!(mcp_entries.len(), 1);
    assert_eq!(tool.skills.lock().await.mcp(mcp_entries.clone()).len(), 1);
    let hidden = [Entry::Document {
        path: None,
        info: parse_json(r#"{"capabilities":{"skills":{"allow":[]}}}"#).unwrap(),
    }];
    let mut selected = Catalog::from_entries(
        &hidden,
        &fixture.root,
        &fixture.root,
        &fixture.root.join("cache"),
    )
    .unwrap();
    selected.source(Source::Embedded(EmbeddedSource { skill: info }));
    assert!(selected.mcp(mcp_entries).is_empty());
    *tool.skills.lock().await = selected;
    for id in ["effect", mcp_id.as_str()] {
        for resource in [None, Some("SKILL.md")] {
            let mut input = serde_json::json!({"id":id});
            if let Some(resource) = resource {
                input["resource"] = resource.into();
            }
            assert_eq!(
                failure(call(&tool, fixture.context(), input).await),
                format!("Unable to load skill {id}")
            );
        }
    }
    assert_eq!(
        sessions.transcript(&fixture.context().session_id).unwrap(),
        before
    );
    service.shutdown().await.unwrap();
    fixture.cleanup();
}
impl ReadInstructions for Instructions {
    fn load(&self, _: Context, paths: Vec<std::path::PathBuf>) -> ConsumerFuture<'_, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().extend(paths);
            Ok(())
        })
    }
}

#[compio::test]
async fn local_skill_rendering_and_active_resource_reads_are_fenced_to_the_skill_directory() {
    let fixture = ToolFixture::new();
    fs::create_dir_all(fixture.root.join("effect")).unwrap();
    fs::write(fixture.root.join("effect/SKILL.md"), "skill").unwrap();
    fs::write(fixture.root.join("effect/reference.md"), "reference text").unwrap();
    fs::write(fixture.root.join("outside.md"), "outside").unwrap();
    let info = Info {
        id: "effect".into(),
        name: "Effect & Rust".into(),
        description: None,
        slash: None,
        autoinvoke: None,
        conflicts: None,
        location: AbsolutePath::new(
            fixture
                .root
                .join("effect/SKILL.md")
                .to_string_lossy()
                .as_ref(),
        )
        .unwrap(),
        content: "\nUse <effect>.\n".into(),
        source: None,
    };
    let output = skill::load_local(&info, &fixture.policy, fixture.context())
        .await
        .unwrap();
    let text = output.output.as_str().unwrap();
    assert!(text.starts_with("<skill_content name=\"Effect &amp; Rust\">\n# Skill: Effect &amp; Rust\n\nUse <effect>.\n\n"));
    assert!(text.contains(&format!(
        "<file>{}</file>",
        fixture.root.join("effect/reference.md").display()
    )));
    assert!(!text.contains("<file>SKILL.md</file>"));
    let instructions = Arc::new(Instructions::default());
    let reader = Read {
        paths: fixture.paths(),
        policy: fixture.policy.clone(),
        instructions: instructions.clone(),
        collator: Arc::new(|left, right| left.cmp(right)),
    };
    let active = ActiveSkill {
        id: "effect".into(),
        name: "Held name".into(),
        entry: None,
    };
    let resource = skill::read_local_resource(
        fixture.root.join("effect").as_path(),
        &active,
        "reference.md",
        &reader,
        fixture.context(),
    )
    .await
    .unwrap();
    assert_eq!(resource.name.as_str(), Some("Held name"));
    assert_eq!(resource.already_active, Some(true));
    assert!(
        resource
            .output
            .as_str()
            .unwrap()
            .ends_with(">\nreference text\n</skill_resource>")
    );
    assert!(instructions.0.lock().unwrap().is_empty());
    assert!(
        skill::read_local_resource(
            fixture.root.join("effect").as_path(),
            &active,
            "../outside.md",
            &reader,
            fixture.context()
        )
        .await
        .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            fixture.root.join("outside.md"),
            fixture.root.join("effect/link.md"),
        )
        .unwrap();
        assert!(
            skill::read_local_resource(
                fixture.root.join("effect").as_path(),
                &active,
                "link.md",
                &reader,
                fixture.context()
            )
            .await
            .is_err()
        );
    }
    fixture.cleanup();
}

mod served {
    use super::*;
    use compio::{
        io::{AsyncRead, AsyncWriteExt},
        net::TcpListener,
    };
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, path::PathBuf};
    pub use ycoding_ai::llm::ToolOutput;
    use ycoding_core::exec::TaskHandle as JoinHandle;
    pub use ycoding_core::{
        resources::skill::Service as Catalog, session::store::Service as Sessions,
    };
    use ycoding_core::{
        resources::{
            config::Entry,
            mcp::{Service as Mcp, client::Hooks, skills as mcp_skills},
        },
        tools::{
            builtin::skill::SkillTool,
            context::Context as ToolContext,
            registry::{Failure, Tool},
        },
    };
    use ycoding_schema::{
        JsonObject,
        permission::{Effect, Rule},
        skill::{EmbeddedSource, Source},
    };
    pub use ycoding_schema::{JsonValue, parse_json};
    pub use ycoding_store::session::NewEvent;

    pub const SKILL_MD: &str = "---\nname: a\ndescription: d\n---\n# Guide\n";

    pub struct Loopback {
        pub url: String,
        task: JoinHandle<()>,
        pub requests: Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    }
    impl Loopback {
        pub async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = requests.clone();
            let task = ycoding_core::exec::spawn_local(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let log = log.clone();
                    ycoding_core::exec::spawn_local(async move {
                        let mut request = Vec::new();
                        let end = loop {
                            let (length, buffer) =
                                stream.read(Vec::with_capacity(2048)).await.unwrap();
                            if length == 0 {
                                return;
                            }
                            request.extend_from_slice(&buffer[..length]);
                            if let Some(offset) =
                                request.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break offset + 4;
                            }
                        };
                        let headers = String::from_utf8(request[..end].to_vec()).unwrap();
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        while request.len() < end + length {
                            let (read, buffer) =
                                stream.read(Vec::with_capacity(2048)).await.unwrap();
                            if read == 0 {
                                return;
                            }
                            request.extend_from_slice(&buffer[..read]);
                        }
                        let body: Value = if length == 0 {
                            Value::Null
                        } else {
                            serde_json::from_slice(&request[end..end + length]).unwrap()
                        };
                        let (status, response) =
                            if headers.starts_with("POST") && body.get("id").is_some() {
                                log.lock().unwrap().push((body["method"].as_str().unwrap().to_owned(),body["params"]["uri"].clone()));
                                (200, reply(&body).to_string())
                            } else {
                                (
                                    if headers.starts_with("POST") {
                                        202
                                    } else {
                                        405
                                    },
                                    String::new(),
                                )
                            };
                        let head = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            response.len()
                        );
                        stream.write_all(head.into_bytes()).await.0.unwrap();
                        stream.write_all(response.into_bytes()).await.0.unwrap();
                    })
                    .detach();
                }
            });
            Self {
                url,
                task,
                requests,
            }
        }
        pub fn entry(&self) -> Value {
            json!({"uri":"skill://a/SKILL.md","frontmatter":{"name":"a","description":"d"},"resources":[{"uri":"skill://a/SKILL.md","digest":mcp_skills::digest(SKILL_MD.as_bytes()),"size":SKILL_MD.len()}]})
        }
        pub fn service(&self, directory: PathBuf) -> Mcp {
            let document = parse_json(
                &json!({"mcp":{"servers":{"loopback":{"type":"remote","url":self.url,"oauth":false}}}})
                    .to_string(),
            )
            .unwrap();
            Mcp::new(
                &[Entry::Document {
                    path: None,
                    info: document,
                }],
                directory,
                "1".into(),
                BTreeMap::new(),
                Hooks::default(),
            )
            .unwrap()
        }
    }
    impl Drop for Loopback {
        fn drop(&mut self) {
            self.task.abort();
        }
    }
    fn reply(body: &Value) -> Value {
        let entry = json!({"uri":"skill://a/SKILL.md","frontmatter":{"name":"a","description":"d"},"resources":[{"uri":"skill://a/SKILL.md","digest":mcp_skills::digest(SKILL_MD.as_bytes()),"size":SKILL_MD.len()}]});
        let hidden = "---\nname: issue-triage\ndescription: Route a ticket.\nmetadata:\n  owner: Support\n---\nUse references/routing.md.\n";
        let reference = "Login → Identity.\r\n";
        let result = match body["method"].as_str().unwrap() {
            "initialize" => Ok(
                json!({"protocolVersion":"2025-11-25","serverInfo":{"name":"loopback","version":"1"},"capabilities":{"tools":{},"prompts":{},"resources":{},"extensions":{"io.modelcontextprotocol/skills":{"directoryRead":true}}}}),
            ),
            "tools/list" => Ok(json!({"tools":[]})),
            "prompts/list" => Ok(json!({"prompts":[]})),
            "resources/list" => Ok(json!({"resources":[]})),
            "resources/templates/list" => Ok(json!({"resourceTemplates":[]})),
            "skills/list" => Ok(
                json!({"resultType":"complete","ttlMs":0,"cacheScope":"server","skills":[entry]}),
            ),
            "skills/get" if body["params"]["uri"] == "skill://support/issue-triage/SKILL.md" => {
                Ok(json!({
                "resultType":"complete","ttlMs":0,"cacheScope":"private","skill":{
                    "uri":body["params"]["uri"],"frontmatter":{"metadata":{"owner":"Support"},"name":"issue-triage","description":"Route a ticket."},
                    "resources":[{"uri":body["params"]["uri"],"digest":mcp_skills::digest(hidden.as_bytes()),"size":hidden.len()},
                        {"uri":"skill://support/issue-triage/references/routing.md","digest":mcp_skills::digest(reference.as_bytes()),"size":reference.len()}]
                }}))
            }
            "skills/get" if body["params"]["uri"] != "skill://a/SKILL.md" => Err(-32602),
            "skills/get" => {
                Ok(json!({"resultType":"complete","ttlMs":0,"cacheScope":"server","skill":entry}))
            }
            "resources/read" => {
                let text = match body["params"]["uri"].as_str().unwrap() {
                    "skill://a/SKILL.md" => SKILL_MD,
                    "skill://support/issue-triage/SKILL.md" => hidden,
                    "skill://support/issue-triage/references/routing.md" => reference,
                    _ => panic!("unlisted resource read"),
                };
                Ok(json!({"contents":[{"uri":body["params"]["uri"],"text":text}]}))
            }
            _ => Err(-32601),
        };
        match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":body["id"],"result":result}),
            Err(code) => {
                json!({"jsonrpc":"2.0","id":body["id"],"error":{"code":code,"message":"Method not found"}})
            }
        }
    }

    pub fn effect_info(fixture: &ToolFixture) -> ycoding_schema::skill::Info {
        fs::create_dir_all(fixture.root.join("effect")).unwrap();
        fs::write(fixture.root.join("effect/SKILL.md"), "skill").unwrap();
        fs::write(fixture.root.join("effect/reference.md"), "reference text").unwrap();
        fs::write(fixture.root.join("outside.md"), "outside").unwrap();
        ycoding_schema::skill::Info {
            id: "effect".into(),
            name: "Effect".into(),
            description: Some("Use Effect".into()),
            slash: None,
            autoinvoke: None,
            conflicts: Some(ycoding_schema::skill::Conflicts {
                skills: vec!["other".into()],
                instructions: vec![],
            }),
            location: AbsolutePath::new(
                fixture
                    .root
                    .join("effect/SKILL.md")
                    .to_string_lossy()
                    .as_ref(),
            )
            .unwrap(),
            content: "# Effect\n\nGuidance".into(),
            source: None,
        }
    }

    pub fn catalog(fixture: &ToolFixture, skills: Vec<ycoding_schema::skill::Info>) -> Catalog {
        let mut catalog = Catalog::new(&fixture.root.join("cache"));
        for skill in skills {
            catalog.source(Source::Embedded(EmbeddedSource { skill }));
        }
        catalog
    }

    pub fn tool(fixture: &ToolFixture, catalog: Catalog, mcp: &Arc<Mcp>) -> SkillTool {
        SkillTool {
            skills: Arc::new(maitake_sync::Mutex::new(catalog)),
            mcp: Arc::downgrade(mcp),
            sessions: Sessions::new(fixture.authority.store.client()),
            reader: Read {
                paths: fixture.paths(),
                policy: fixture.policy.clone(),
                instructions: Arc::new(Instructions::default()),
                collator: Arc::new(|left, right| left.cmp(right)),
            },
            policy: fixture.policy.clone(),
        }
    }

    pub fn empty_mcp(fixture: &ToolFixture) -> Mcp {
        Mcp::new(
            &[],
            fixture.root.clone(),
            "1".into(),
            BTreeMap::new(),
            Hooks::default(),
        )
        .unwrap()
    }

    pub async fn call(
        tool: &SkillTool,
        context: ToolContext,
        input: Value,
    ) -> Result<ToolOutput, Failure> {
        tool.settle(parse_json(&input.to_string()).unwrap(), context)
            .await
    }

    pub fn text(output: &ToolOutput) -> String {
        match output.content.as_slice() {
            [ycoding_schema::llm::ToolContent::Text(text)] => {
                text.text.as_str().unwrap().to_owned()
            }
            other => panic!("unexpected content {other:?}"),
        }
    }

    pub fn failure(result: Result<ToolOutput, Failure>) -> String {
        match result {
            Err(Failure::Tool { message, .. }) => message,
            Err(other) => panic!("unexpected failure {other:?}"),
            Ok(output) => panic!("unexpected success {output:?}"),
        }
    }

    pub fn field(output: &ToolOutput, key: &str) -> Option<JsonValue> {
        let JsonValue::Object(structured) = &output.structured else {
            panic!("structured output is not an object")
        };
        structured.get(&key.into()).cloned()
    }

    pub fn string(output: &ToolOutput, key: &str) -> Option<String> {
        match field(output, key) {
            Some(JsonValue::String(value)) => value.as_str().map(str::to_owned),
            _ => None,
        }
    }

    pub fn flag(output: &ToolOutput, key: &str) -> Option<bool> {
        match field(output, key) {
            Some(JsonValue::Bool(value)) => Some(value),
            _ => None,
        }
    }

    pub async fn record(
        sessions: &Sessions,
        assistant: &str,
        now: i64,
        id: &str,
        output: &JsonValue,
    ) {
        record_input(sessions, assistant, now, json!({"id":id}), output).await;
    }

    pub async fn record_input(
        sessions: &Sessions,
        assistant: &str,
        now: i64,
        input: Value,
        output: &JsonValue,
    ) {
        let steps: [(&str, &str, JsonValue); 5] = [
            (
                "session.step.started.1",
                "step",
                parse_json(r#"{"agent":"build","model":{"providerID":"local","id":"test"}}"#)
                    .unwrap(),
            ),
            (
                "session.tool.input.started.1",
                "input",
                parse_json(r#"{"name":"skill"}"#).unwrap(),
            ),
            (
                "session.tool.input.ended.1",
                "ended",
                parse_json(r#"{"text":"{}"}"#).unwrap(),
            ),
            (
                "session.tool.called.1",
                "called",
                parse_json(&json!({"input":input,"executed":false}).to_string()).unwrap(),
            ),
            ("session.tool.success.1", "success", {
                let mut data = JsonObject::new();
                data.insert("structured".into(), output.clone());
                data.insert("content".into(), JsonValue::Array(vec![]));
                data.insert("executed".into(), JsonValue::Bool(false));
                JsonValue::Object(data)
            }),
        ];
        for (kind, suffix, fields) in steps {
            let JsonValue::Object(mut data) = fields else {
                unreachable!()
            };
            data.insert("sessionID".into(), JsonValue::String("ses_tool".into()));
            data.insert(
                "assistantMessageID".into(),
                JsonValue::String(format!("msg_{assistant}").into()),
            );
            if suffix != "step" {
                data.insert(
                    "callID".into(),
                    JsonValue::String(format!("call_{assistant}").into()),
                );
            }
            sessions
                .publish(NewEvent {
                    id: format!("evt_{assistant}_{suffix}").into(),
                    aggregate_id: "ses_tool".into(),
                    created: now,
                    type_: kind.into(),
                    data: JsonValue::Object(data),
                })
                .await
                .unwrap();
        }
    }

    pub fn deny_all(action: &str) -> Vec<Rule> {
        vec![Rule {
            action: action.into(),
            resource: "*".into(),
            effect: Effect("deny".into()),
        }]
    }
}

#[compio::test]
async fn skill_tool_is_advertised_with_the_ts_contract_and_follows_the_permission_filter() {
    use served::*;
    let fixture = ToolFixture::new();
    let registry = fixture.registry();
    let mcp = Arc::new(empty_mcp(&fixture));
    let _registration = registry
        .register(
            vec![(
                "skill".into(),
                Arc::new(tool(&fixture, catalog(&fixture, vec![]), &mcp))
                    as Arc<dyn ycoding_core::tools::registry::Tool>,
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    let definitions = registry.materialize(&[]).definitions;
    assert_eq!(
        definitions
            .iter()
            .filter_map(|definition| definition.name.as_str())
            .collect::<Vec<_>>(),
        ["skill", "execute"]
    );
    let definition = definitions
        .iter()
        .find(|definition| definition.name.as_str() == Some("skill"))
        .unwrap();
    assert_eq!(
        definition.description.as_str().unwrap(),
        "Load a specialized skill when the task at hand matches one of the available skills in the instructions.\n\nUse this tool to inject the skill's instructions and resources into the current conversation. The output may contain detailed workflow guidance as well as references to scripts, files, etc. in the same directory as the skill.\n\nThe skill ID must match one of the available skills in the instructions. For an MCP skill, you can instead supply its configured server and full SKILL.md URI, even if it is not listed."
    );
    let schema = ycoding_schema::stringify_json(&definition.input_schema);
    assert!(schema.contains(r#""required":["id"]"#), "{schema}");
    assert!(
        schema.contains(r#""required":["server","uri"]"#),
        "{schema}"
    );
    assert!(schema.contains("The ID of the skill from the available skills list"));
    assert!(schema.contains("Supporting file path for an active skill."));
    assert!(
        registry
            .materialize(&deny_all("skill"))
            .definitions
            .is_empty()
    );
    fixture.cleanup();
}

#[compio::test]
async fn skill_tool_loads_authorized_skills_and_rejects_denied_unknown_and_inactive_ids() {
    use served::*;
    let fixture = ToolFixture::new();
    let info = effect_info(&fixture);
    let mcp = Arc::new(empty_mcp(&fixture));
    let tool = tool(&fixture, catalog(&fixture, vec![info.clone()]), &mcp);
    let loaded = call(
        &tool,
        fixture.context(),
        serde_json::json!({"id": "effect"}),
    )
    .await
    .unwrap();
    let reference = fixture.root.join("effect/reference.md");
    assert_eq!(
        text(&loaded),
        skill::to_model_output(&info, &[reference.to_string_lossy().into_owned()])
            .as_str()
            .unwrap()
    );
    assert_eq!(string(&loaded, "name").as_deref(), Some("Effect"));
    assert_eq!(
        string(&loaded, "directory").as_deref(),
        fixture.root.join("effect").to_str()
    );
    assert_eq!(flag(&loaded, "alreadyActive"), None);
    assert!(
        ycoding_schema::stringify_json(&field(&loaded, "conflicts").unwrap())
            .contains(r#""skills":["other"]"#)
    );
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": "missing"})
            )
            .await
        ),
        "Local skill missing was not found in the configured skill roots"
    );
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": "effect", "resource": "reference.md"})
            )
            .await
        ),
        "Skill effect is not active in this Session. Call the skill tool with only its ID before reading a resource."
    );
    fixture.deny("skill", "effect");
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": "effect"})
            )
            .await
        ),
        "Permission policy rejected loading skill effect"
    );
    fixture.cleanup();
}

#[compio::test]
async fn discovered_claude_skill_resources_require_explicit_activation_and_use_the_winning_root() {
    use served::*;
    use ycoding_core::resources::config::Entry;
    let fixture = ToolFixture::new();
    let id = "claude-subagent-routing";
    let path = "references/routing-policy.md";
    let claude = fixture.root.join(".claude");
    let agents = fixture.root.join(".agents");
    for (root, content) in [(&claude, "Claude fixture"), (&agents, "Agents fixture")] {
        let skill = root.join("skills").join(id);
        fs::create_dir_all(skill.join("references")).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: {id}\ndescription: Disposable skill fixture\n---\n\nRead {path}.\n"
            ),
        )
        .unwrap();
        fs::write(skill.join(path), content).unwrap();
    }
    let catalog = Catalog::from_entries(
        &[
            Entry::AgentsDirectory(agents),
            Entry::ClaudeDirectory(claude),
        ],
        &fixture.root,
        &fixture.root,
        &fixture.root.join("cache"),
    )
    .unwrap();
    let mcp = Arc::new(empty_mcp(&fixture));
    let tool = tool(&fixture, catalog, &mcp);
    let absent = serde_json::json!({"id": "absent-fixture", "resource": path});
    assert_eq!(
        failure(call(&tool, fixture.context(), absent).await),
        "Local skill absent-fixture was not found in the configured skill roots",
    );
    let input = serde_json::json!({"id": id, "resource": path});
    assert!(failure(call(&tool, fixture.context(), input.clone()).await).contains("is not active"));
    let loaded = call(&tool, fixture.context(), serde_json::json!({"id": id}))
        .await
        .unwrap();
    let sessions = Sessions::new(fixture.authority.store.client());
    record(&sessions, "first", 100, id, &loaded.structured).await;
    let resource = call(&tool, fixture.context(), input.clone()).await.unwrap();
    assert!(text(&resource).contains("Agents fixture"));
    let missing = serde_json::json!({"id": id, "resource": "references/missing.md"});
    assert_eq!(
        failure(call(&tool, fixture.context(), missing.clone()).await),
        "Resource references/missing.md was not found in active skill claude-subagent-routing",
    );
    fixture.deny("read", "*");
    assert_eq!(
        failure(call(&tool, fixture.context(), input).await),
        "Could not authorize reading references/routing-policy.md for skill claude-subagent-routing",
    );
    assert_eq!(
        failure(call(&tool, fixture.context(), missing).await),
        "Could not authorize reading references/missing.md for skill claude-subagent-routing",
    );
    fixture.cleanup();
}

#[compio::test]
async fn skill_tool_reports_a_duplicate_load_as_already_active_without_a_new_activation() {
    use served::*;
    use ycoding_core::session::skill_status;
    let fixture = ToolFixture::new();
    let info = effect_info(&fixture);
    let mcp = Arc::new(empty_mcp(&fixture));
    let tool = tool(&fixture, catalog(&fixture, vec![info]), &mcp);
    let sessions = Sessions::new(fixture.authority.store.client());
    let first = call(
        &tool,
        fixture.context(),
        serde_json::json!({"id": "effect"}),
    )
    .await
    .unwrap();
    record(&sessions, "first", 100, "effect", &first.structured).await;
    let active = skill_status::list(
        &sessions.transcript(&fixture.context().session_id).unwrap(),
        &[],
    );
    assert_eq!(active.len(), 1);
    let second = call(
        &tool,
        fixture.context(),
        serde_json::json!({"id": "effect"}),
    )
    .await
    .unwrap();
    assert_eq!(
        text(&second),
        "Skill Effect is already active for this session."
    );
    assert_eq!(flag(&second, "alreadyActive"), Some(true));
    assert_eq!(string(&second, "directory").as_deref(), Some(""));
    record(&sessions, "second", 200, "effect", &second.structured).await;
    let statuses = skill_status::list(
        &sessions.transcript(&fixture.context().session_id).unwrap(),
        &[],
    );
    assert_eq!(statuses.len(), 1);
    assert_eq!(
        statuses[0].activation_message_id.as_lossless().as_str(),
        Some("msg_first")
    );
    let resource = call(
        &tool,
        fixture.context(),
        serde_json::json!({"id": "effect", "resource": "reference.md"}),
    )
    .await
    .unwrap();
    assert!(text(&resource).ends_with(">\nreference text\n</skill_resource>"));
    assert_eq!(flag(&resource, "alreadyActive"), Some(true));
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": "effect", "resource": "../outside.md"})
            )
            .await
        ),
        "Unable to read ../outside.md for skill effect"
    );
    fixture.cleanup();
}

#[compio::test]
async fn skill_tool_loads_an_mcp_served_skill_under_a_content_bound_approval_and_reads_its_resources()
 {
    use served::*;
    use ycoding_core::{resources::mcp::skills as mcp_skills, session::skill_status};
    let fixture = ToolFixture::new();
    let server = Loopback::start().await;
    let held = mcp_skills::entry(
        &"loopback".into(),
        &parse_json(&server.entry().to_string()).unwrap(),
    )
    .unwrap();
    let id = mcp_skills::id(&"loopback".into(), &held.uri);
    let manifest = mcp_skills::identity_by(&held, |left, right| left.cmp(right));
    let mcp = Arc::new(server.service(fixture.root.clone()));
    let tool = tool(&fixture, catalog(&fixture, vec![]), &mcp);
    let sessions = Sessions::new(fixture.authority.store.client());
    fixture.deny("skill", &manifest);
    assert_eq!(
        failure(call(&tool, fixture.context(), serde_json::json!({"id": id})).await),
        format!("Unable to load skill {id}")
    );
    fixture.authority.rules.lock().unwrap().pop();
    let loaded = call(&tool, fixture.context(), serde_json::json!({"id": id}))
        .await
        .unwrap();
    let body = text(&loaded);
    assert!(
        body.starts_with("<skill_content name=\"a\" origin=\"loopback\">\n# Skill: a\n\n# Guide\n\nBase directory for this skill: skill://a\n"),
        "{body}"
    );
    assert!(body.contains("This skill is served over MCP by \"loopback\"."));
    assert!(body.contains("<skill_files>\n</skill_files>"));
    assert_eq!(string(&loaded, "name").as_deref(), Some("a"));
    assert_eq!(string(&loaded, "directory").as_deref(), Some(""));
    assert_eq!(
        field(&loaded, "entry"),
        Some(ycoding_schema::DomainEncode::encode(&held))
    );
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": id, "resource": "SKILL.md"})
            )
            .await
        ),
        format!("Unable to load skill {id}")
    );
    record(&sessions, "mcp", 100, &id, &loaded.structured).await;
    assert!(
        skill_status::mcp_activation(
            &sessions.transcript(&fixture.context().session_id).unwrap(),
            &id.as_str().into()
        )
        .is_some()
    );
    let again = call(&tool, fixture.context(), serde_json::json!({"id": id}))
        .await
        .unwrap();
    assert_eq!(text(&again), "Skill a is already active for this session.");
    assert_eq!(flag(&again, "alreadyActive"), Some(true));
    let resource = call(
        &tool,
        fixture.context(),
        serde_json::json!({"id": id, "resource": "SKILL.md"}),
    )
    .await
    .unwrap();
    assert_eq!(
        text(&resource),
        format!(
            "<skill_resource uri=\"skill://a/SKILL.md\" origin=\"loopback\">\n{SKILL_MD}\n</skill_resource>"
        )
    );
    assert_eq!(flag(&resource, "alreadyActive"), Some(true));
    for reference in ["other.md", "../b/SKILL.md"] {
        assert_eq!(
            failure(
                call(
                    &tool,
                    fixture.context(),
                    serde_json::json!({"id": id, "resource": reference})
                )
                .await
            ),
            format!("Unable to read {reference} for skill {id}")
        );
    }
    fixture.deny("skill", &manifest);
    assert_eq!(
        failure(
            call(
                &tool,
                fixture.context(),
                serde_json::json!({"id": id, "resource": "SKILL.md"})
            )
            .await
        ),
        format!("Unable to read SKILL.md for skill {id}")
    );
    fixture.cleanup();
}

#[compio::test]
async fn mcp_uri_loads_unlisted_entry_and_reopens_with_the_same_catalog_identity() {
    use serde_json::json;
    use served::*;
    use ycoding_core::{resources::mcp::skills, session::skill_status};
    let fixture = ToolFixture::new();
    let server = Loopback::start().await;
    let uri = "skill://support/issue-triage/SKILL.md";
    let id = skills::id(&"loopback".into(), &uri.into());
    let mcp = Arc::new(server.service(fixture.root.clone()));
    let subject = tool(&fixture, catalog(&fixture, vec![]), &mcp);
    let address = json!({"server":"loopback","uri":uri});
    let loaded = call(&subject, fixture.context(), address.clone())
        .await
        .unwrap();
    assert!(text(&loaded).contains("origin=\"loopback\""));
    assert!(text(&loaded).contains("Use references/routing.md."));
    assert!(!text(&loaded).contains("Identity"));
    assert_eq!(string(&loaded, "skillID").as_deref(), Some(id.as_str()));
    let reads = || {
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method.starts_with("skills/") || method == "resources/read")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        reads(),
        vec![
            ("skills/get".into(), json!(uri)),
            ("resources/read".into(), json!(uri))
        ]
    );
    record_input(
        &subject.sessions,
        "unlisted",
        100,
        address,
        &loaded.structured,
    )
    .await;
    let reopened = tool(&fixture, catalog(&fixture, vec![]), &mcp);
    let messages = reopened
        .sessions
        .context(&fixture.context().session_id)
        .unwrap();
    let active = skill_status::mcp_activation(&messages, &id.clone().into()).unwrap();
    assert_eq!(active.entry.uri.as_str(), Some(uri));
    let again = call(&reopened, fixture.context(), json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(flag(&again, "alreadyActive"), Some(true));
    let resource = call(
        &reopened,
        fixture.context(),
        json!({"server":"loopback","uri":uri,"resource":"references/routing.md"}),
    )
    .await
    .unwrap();
    assert!(text(&resource).contains("Login → Identity.\r\n"));
    assert!(text(&resource).contains("loopback"));
    assert_eq!(
        reads()
            .iter()
            .filter(|(method, _)| method == "resources/read")
            .count(),
        2
    );
    mcp.shutdown().await.unwrap();
    fixture.cleanup();
}

#[compio::test]
async fn mcp_uri_rejects_ambiguous_or_untrusted_targets_without_reading() {
    use serde_json::json;
    use served::*;
    use ycoding_core::resources::mcp::skills;
    let fixture = ToolFixture::new();
    let server = Loopback::start().await;
    let mcp = Arc::new(server.service(fixture.root.clone()));
    let subject = tool(&fixture, catalog(&fixture, vec![]), &mcp);
    let uri = "skill://a/SKILL.md";
    let id = skills::id(&"loopback".into(), &uri.into());
    for input in [
        json!({"server":"loopback"}),
        json!({"uri":uri}),
        json!({"id":id,"server":"loopback"}),
        json!({"id":id,"server":"loopback","uri":uri}),
        json!({"server":"loopback","uri":"skill://a/%2e%2e/a/SKILL.md"}),
        json!({"server":"loopback","uri":uri,"resource":"SKILL.md"}),
    ] {
        failure(call(&subject, fixture.context(), input).await);
    }
    assert!(server.requests.lock().unwrap().is_empty());
    fixture.deny("skill", &id);
    for input in [
        json!({"server":"loopback","uri":uri}),
        json!({"server":"loopback","uri":"skill://missing/SKILL.md"}),
        json!({"server":"unknown","uri":uri}),
    ] {
        failure(call(&subject, fixture.context(), input).await);
    }
    assert!(
        !server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "resources/read")
    );
    mcp.shutdown().await.unwrap();
    fixture.cleanup();
}

#[compio::test]
async fn mcp_skill_calls_retain_the_service_through_approval_and_release_it_on_settlement() {
    use served::*;
    use ycoding_core::tools::policy::permissions::Permissions;
    for resource in [false, true] {
        let fixture = ToolFixture::new();
        let server = Loopback::start().await;
        let mcp = Arc::new(server.service(fixture.root.clone()));
        let id = ycoding_core::resources::mcp::skills::id(
            &"loopback".into(),
            &"skill://a/SKILL.md".into(),
        );
        let mut tool = tool(&fixture, catalog(&fixture, vec![]), &mcp);
        assert_eq!(Arc::strong_count(&mcp), 1);
        if resource {
            let loaded = call(&tool, fixture.context(), serde_json::json!({"id": id}))
                .await
                .unwrap();
            record(&tool.sessions, "mcp", 100, &id, &loaded.structured).await;
        }
        fixture.authority.session("ses_tool", None, 0, false, None);
        fixture.authority.rules.lock().unwrap().clear();
        let requested = Arc::new(maitake_sync::WaitQueue::new());
        let notify = requested.clone();
        let publisher = fixture.authority.publisher();
        let permissions = Permissions::new(
            fixture.authority.authority(),
            ycoding_schema::project_id::ProjectId::new("project").unwrap(),
            Arc::new(move |event| {
                publisher(event)?;
                notify.wake();
                Ok(())
            }),
        );
        tool.policy = Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
            permissions: permissions.clone(),
            guardrails: fixture.policy.guardrails.clone(),
        });
        let input = if resource {
            serde_json::json!({"id": id, "resource": "SKILL.md"})
        } else {
            serde_json::json!({"id": id})
        };
        let held = Arc::downgrade(&mcp);
        let mut pending = Box::pin(call(&tool, fixture.context(), input.clone()));
        {
            use futures_util::FutureExt;
            futures_util::select! {
                result = (&mut pending).fuse() => panic!("skill call settled before approval: {result:?}"),
                _ = requested.wait().fuse() => {},
                _ = ycoding_core::exec::sleep(std::time::Duration::from_secs(5)).fuse() => panic!("skill approval was not requested"),
            }
        }
        drop(mcp);
        assert!(held.upgrade().is_some());
        permissions
            .reply(
                &permissions.list()[0].id,
                ycoding_schema::permission::Reply("once".into()),
                None,
            )
            .unwrap();
        let output = pending.await.unwrap();
        assert!(text(&output).contains("# Guide"));
        assert_eq!(flag(&output, "alreadyActive"), resource.then_some(true));
        assert!(held.upgrade().is_none());
        let expected = if resource {
            format!("Unable to read SKILL.md for skill {id}")
        } else {
            format!("Unable to load skill {id}")
        };
        assert_eq!(
            failure(call(&tool, fixture.context(), input).await),
            expected
        );
        fixture.cleanup();
    }
}

#[compio::test]
async fn skill_resource_reads_stay_bound_to_the_recorded_activation_directory() {
    use served::*;
    use ycoding_schema::JsonObject;
    let bound = |fixture: &ToolFixture| {
        for (root, reference) in [
            ("home", "home reference"),
            ("workspace", "replacement reference"),
        ] {
            let directory = fixture.root.join(root).join("effect");
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("SKILL.md"), "skill").unwrap();
            fs::write(directory.join("reference.md"), reference).unwrap();
        }
        let info = |root: &str, content: &str| Info {
            id: "effect".into(),
            name: "Effect".into(),
            description: None,
            slash: None,
            autoinvoke: None,
            conflicts: None,
            location: AbsolutePath::new(
                fixture
                    .root
                    .join(root)
                    .join("effect/SKILL.md")
                    .to_string_lossy()
                    .as_ref(),
            )
            .unwrap(),
            content: content.into(),
            source: None,
        };
        (
            info("home", "Home guidance"),
            info("workspace", "Workspace guidance"),
        )
    };

    let fixture = ToolFixture::new();
    let (home, workspace) = bound(&fixture);
    let home_directory = fixture.root.join("home/effect");
    let mcp = Arc::new(empty_mcp(&fixture));
    let subject = tool(&fixture, catalog(&fixture, vec![home]), &mcp);
    let sessions = Sessions::new(fixture.authority.store.client());
    let first = call(
        &subject,
        fixture.context(),
        serde_json::json!({"id":"effect"}),
    )
    .await
    .unwrap();
    assert_eq!(
        string(&first, "directory"),
        Some(home_directory.to_string_lossy().into_owned())
    );
    record(&sessions, "bind", 100, "effect", &first.structured).await;
    for replacement in [vec![workspace.clone()], vec![]] {
        *subject.skills.lock().await = catalog(&fixture, replacement);
        let resource = call(
            &subject,
            fixture.context(),
            serde_json::json!({"id":"effect","resource":"reference.md"}),
        )
        .await
        .unwrap();
        let value = text(&resource);
        assert!(value.contains("home reference"), "{value}");
        assert!(!value.contains("replacement reference"), "{value}");
    }
    fixture.cleanup();

    let fixture = ToolFixture::new();
    let (_, workspace) = bound(&fixture);
    let home_directory = fixture.root.join("home/effect");
    let mcp = Arc::new(empty_mcp(&fixture));
    let subject = tool(&fixture, catalog(&fixture, vec![workspace]), &mcp);
    let sessions = Sessions::new(fixture.authority.store.client());
    let explicit = |event: &str, now: i64, directory: Option<&str>| {
        let mut data = JsonObject::new();
        data.insert("sessionID".into(), JsonValue::String("ses_tool".into()));
        data.insert("id".into(), JsonValue::String("effect".into()));
        data.insert("name".into(), JsonValue::String("Effect".into()));
        data.insert("text".into(), JsonValue::String("guidance".into()));
        if let Some(directory) = directory {
            data.insert("directory".into(), JsonValue::String(directory.into()));
        }
        NewEvent {
            id: event.into(),
            aggregate_id: "ses_tool".into(),
            created: now,
            type_: "session.skill.activated.1".into(),
            data: JsonValue::Object(data),
        }
    };
    sessions
        .publish(explicit(
            "evt_explicit",
            100,
            Some(home_directory.to_string_lossy().as_ref()),
        ))
        .await
        .unwrap();
    let resource = call(
        &subject,
        fixture.context(),
        serde_json::json!({"id":"effect","resource":"reference.md"}),
    )
    .await
    .unwrap();
    assert!(text(&resource).contains("home reference"));
    fixture.cleanup();

    let fixture = ToolFixture::new();
    let (_, workspace) = bound(&fixture);
    let mcp = Arc::new(empty_mcp(&fixture));
    let subject = tool(&fixture, catalog(&fixture, vec![workspace]), &mcp);
    let sessions = Sessions::new(fixture.authority.store.client());
    for (event, now, directory) in [
        ("evt_missing", 100, None),
        ("evt_relative", 200, Some("relative/skill")),
    ] {
        let mut data = JsonObject::new();
        data.insert("sessionID".into(), JsonValue::String("ses_tool".into()));
        data.insert("id".into(), JsonValue::String("effect".into()));
        data.insert("name".into(), JsonValue::String("Effect".into()));
        data.insert("text".into(), JsonValue::String("guidance".into()));
        if let Some(directory) = directory {
            data.insert("directory".into(), JsonValue::String(directory.into()));
        }
        sessions
            .publish(NewEvent {
                id: event.into(),
                aggregate_id: "ses_tool".into(),
                created: now,
                type_: "session.skill.activated.1".into(),
                data: JsonValue::Object(data),
            })
            .await
            .unwrap();
        assert_eq!(
            failure(
                call(
                    &subject,
                    fixture.context(),
                    serde_json::json!({"id":"effect","resource":"reference.md"}),
                )
                .await
            ),
            "Unable to read reference.md for skill effect: the active skill has no usable source directory. Complete compaction or switch agents, then load the skill again."
        );
    }
    fixture.cleanup();
}
