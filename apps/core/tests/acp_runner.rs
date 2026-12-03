#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    sync::Arc,
    time::Duration,
};
use ycoding_core::{
    platform::sandbox,
    process::guardrails::{Guardrails, Limits, Paths, Settings},
    resources::{
        agent, attachment_store, catalog::Catalog, credential, domain_state::DomainState, model,
        tool_output_store,
    },
    session::{
        run_coordinator::{Coordinator, Error, InterruptReason},
        runner::{AntigravityHost, Clock, Local, Services, WallClock},
        store::Service,
    },
    tools::{
        builtin::antigravity::CatalogSource,
        context::policy::LeafPolicy,
        policy::{Authority, permissions::Permissions},
        registry::{DynamicTool, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, JsonObject, model::Ref, parse_json, permission, project_id::ProjectId, session,
};

#[path = "filesystem_fixture.rs"]
#[allow(dead_code)]
mod filesystem_fixture;
#[path = "session_support/mod.rs"]
mod support;

#[tokio::test]
async fn interrupting_a_parked_acp_prompt_cancels_only_its_own_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = filesystem_fixture::Fixture::new();
        let executable = fixture.write("agent", format!("#!/bin/sh\nif [ \"$3\" = models ]; then\n  printf '%s\\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'\n  exit 0\nfi\nexec 3>&1\nexec '{}' --ignored --exact acp_wire_agent --nocapture 1>&2\n", std::env::current_exe().unwrap().display()));
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let store = support::store();
        let directory = fixture.0.to_str().unwrap();
        let rows = ["ses_one", "ses_two"].map(|id| {
            let mut row = support::record(id);
            row.directory = directory.into();
            row.agent = Some("build".into());
            row
        });
        store.submit(move |tx| {
            for row in rows { ycoding_store::session::SessionTable::put(tx, &row)?; }
            Ok(())
        }).unwrap().await.unwrap();

        let rules = permission::Ruleset::decode(&parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let authority = Authority { store: store.client(), agents: Arc::new(move |_| Some(("build".into(), rules.clone()))) };
        let publish: ycoding_core::tools::policy::Publisher = Arc::new(|_| Ok(()));
        let permissions = Permissions::new(authority.clone(), ProjectId::new("prj_one").unwrap(), publish.clone());
        let guardrails = Guardrails::new(authority, permissions.clone(), Settings {
            paths: Paths { workdir: directory.into(), project: directory.into(), home: directory.into(), tmpdir: None, trusted_paths: vec![] },
            global_roots: vec![], custom: Arc::new(Vec::new), enabled: false, limits: Limits::default(), decide_reviews: false, decide_hard_reviews: false,
        }, publish);
        let tools = Arc::new(Registry::new(Arc::new(tool_output_store::Store::new(&ycoding_core::resources::config::Roots::development(&fixture.0).unwrap())), None, Default::default(), Arc::new(|left, right| left.cmp(right))));
        let (started, mut entered) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let finish = release.clone();
        let _tool = tools.register(vec![("fixture_wait".into(), Arc::new(DynamicTool::new("Wait for the fixture", parse_json(r#"{"type":"object","properties":{}}"#).unwrap(), None, None, move |_, context| {
            let finish = finish.clone();
            let id = context.session_id.clone();
            started.send(id).unwrap();
            Box::pin(async move {
                finish.notified().await;
                Ok(ycoding_ai::llm::ToolOutput { structured: ycoding_schema::JsonValue::Object(JsonObject::new()), content: vec![] })
            })
        })))], ycoding_core::tools::registry::Options::direct()).unwrap();
        let clock = Arc::new(WallClock);
        let service = Service::new(store.client());
        let services = Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            store: service.clone(), events: ycoding_core::event_feed::Feed::attach(&store.client()),
            location: ycoding_schema::location::Ref::decode(&parse_json(&json!({"directory":directory}).to_string()).unwrap()).unwrap(),
            models: Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            agents: DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credential::Service::new(store.client()), tools,
            attachments: Arc::new(attachment_store::Store::new(fixture.0.join("attachments")).unwrap()), instructions: vec![], analysis: None, clock,
            executor: Arc::new(ycoding_ai::route::Executor::new(ycoding_ai::route::Executor::http_client().unwrap())),
            compaction: Default::default(), guardrails: guardrails.clone(), helpers: Default::default(), cursor: None, skill_resolver: None, snapshots: None,
            configuration: None, image_analyzer: None, extensions: vec![], session_tools: None, claude: None, auth: None,
        };
        let host = AntigravityHost::new(CatalogSource::new(Some(executable.clone()), Some(fixture.0.clone())), Some(executable), LeafPolicy { permissions, guardrails }, sandbox::Mode::Disabled);
        let runner = Arc::new(Local::new(services).with_antigravity(host));
        let coordinator = Coordinator::new(runner.clone());
        let one = session::Id::new("ses_one").unwrap();
        let two = session::Id::new("ses_two").unwrap();
        let model = Ref::decode(&parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#).unwrap()).unwrap();
        for (id, message, role) in [(&one, "msg_hold_one", "cancelled fixture"), (&two, "msg_hold_two", "sibling fixture")] {
            runner.switch_model(&coordinator, id, &model, None).await.unwrap();
            service.admit(ycoding_core::session::pending::Request {
                id: ycoding_schema::session_message::Id::new(message).unwrap(),
                session_id: id.clone(),
                input: ycoding_schema::session_pending::Message::decode(&parse_json(&json!({"type":"user","data":{"text":format!("{role} at {}", fixture.0.display())},"delivery":"steer"}).to_string()).unwrap()).unwrap(),
                event_id: ycoding_schema::event::Id::new(format!("evt_{message}")).unwrap(),
                created: 4,
            }).await.unwrap();
        }
        let first = tokio::spawn({ let coordinator = coordinator.clone(); let one = one.clone(); async move { coordinator.run(&one).await } });
        let second = tokio::spawn({ let coordinator = coordinator.clone(); let two = two.clone(); async move { coordinator.run(&two).await } });
        let mut waiting = [entered.recv().await.unwrap(), entered.recv().await.unwrap()];
        waiting.sort();
        assert_eq!(waiting, [one.clone(), two.clone()]);
        coordinator.interrupt(&one, InterruptReason::User).await.unwrap();
        assert!(matches!(first.await.unwrap(), Err(Error::Interrupted(InterruptReason::User))));
        assert_eq!(fs::read_to_string(fixture.0.join("cancelled")).unwrap(), "cancel acknowledged and session closed\n");
        assert!(!second.is_finished());
        release.notify_one();
        second.await.unwrap().unwrap();
        assert_eq!(fs::read_to_string(fixture.0.join("sibling")).unwrap(), "tool result received\n");
        coordinator.shutdown().await.unwrap();
    }).await.unwrap();
}

#[test]
#[ignore = "stdio peer launched by the parked ACP interruption case"]
fn acp_wire_agent() {
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    let mut mcp = None;
    let mut completed = None;
    let mut pending = None;
    let mut marker = None;
    let mut connection = None;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}})
            }
            Some("session/new") => {
                mcp = params["mcpServers"].as_array().unwrap().first().cloned();
                json!({"sessionId":if mcp.is_some() {"active"} else {"capacity"},"_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}})
            }
            Some("session/set_config_option") => {
                let session = &params["sessionId"];
                let selected = if params["configId"] == "thought_level" {
                    "low"
                } else {
                    "high"
                };
                let options = [("model", "gemini-4-neon"), ("thought_level", selected)].map(|(id, value)| json!({"id":id,"name":id,"type":"select","currentValue":value,"options":[{"value":value,"name":value}]}));
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"config_option_update","configOptions":options}}}),
                );
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"usage_update","used":0,"size":100000}}}),
                );
                json!({"configOptions":options})
            }
            Some("session/prompt") => {
                assert_eq!(params["sessionId"], "active");
                let text = params["prompt"][0]["text"].as_str().unwrap();
                let (identity, directory) = text.split_once(" fixture at ").unwrap();
                marker = Some(Path::new(directory).join(identity));
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","id":80,"method":"session/request_permission","params":{"sessionId":"active","toolCall":{"toolCallId":"fixture-call","name":"mcp_ycoding_fixture_wait","args":{},"rawInput":{}},"options":[{"optionId":"continue","name":"Allow once","kind":"allow_once"}]}}),
                );
                pending = Some(request["id"].clone());
                continue;
            }
            Some("session/cancel") => {
                assert_eq!(params["sessionId"], "active");
                assert_eq!(marker.as_ref().unwrap().file_name().unwrap(), "cancelled");
                write_json(
                    &mut out,
                    json!({"jsonrpc":"2.0","id":pending.take().unwrap(),"result":{"stopReason":"cancelled"}}),
                );
                completed = Some("cancel acknowledged and session closed\n");
                continue;
            }
            Some("session/close") => {
                if params["sessionId"] == "active"
                    && let Some(completed) = completed.take()
                {
                    fs::write(marker.take().unwrap(), completed).unwrap();
                }
                json!({})
            }
            None if request["id"] == 80 => {
                assert_eq!(
                    request["result"]["outcome"],
                    json!({"outcome":"selected","optionId":"continue"})
                );
                let env = mcp.as_ref().unwrap()["env"].as_array().unwrap();
                let value = |key| {
                    env.iter().find(|item| item["name"] == key).unwrap()["value"]
                        .as_str()
                        .unwrap()
                };
                let mut socket = UnixStream::connect(value("YCODING_PROVIDER_MCP_SOCKET")).unwrap();
                socket
                    .write_all(value("YCODING_PROVIDER_MCP_CAPABILITY").as_bytes())
                    .unwrap();
                let mut input = BufReader::new(socket.try_clone().unwrap());
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),
                );
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                );
                write_json(
                    &mut socket,
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fixture_wait","arguments":{}}}),
                );
                if marker.as_ref().unwrap().file_name().unwrap() == "sibling" {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    let response: Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(response["id"], 2);
                    assert_ne!(response["result"]["isError"], true);
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sibling finished"}}}}),
                    );
                    write_json(
                        &mut out,
                        json!({"jsonrpc":"2.0","id":pending.take().unwrap(),"result":{"stopReason":"end_turn"}}),
                    );
                    // A settled turn parks the ACP session for the next turn instead of closing it.
                    fs::write(marker.as_ref().unwrap(), "tool result received\n").unwrap();
                }
                connection = Some(socket);
                continue;
            }
            _ => panic!("unexpected fixture method"),
        };
        write_json(
            &mut out,
            json!({"jsonrpc":"2.0","id":request["id"],"result":result}),
        );
    }
    drop(connection);
}

fn write_json(output: &mut impl Write, value: Value) {
    writeln!(output, "{value}").unwrap();
    output.flush().unwrap();
}
