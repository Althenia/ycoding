use super::{
    AcpProtocol, Bridge, Client, PromptOutcome, PromptResponse, finish_prompt, pump, send_prompt,
};
use agent_client_protocol::v1::schema;
use agent_client_protocol::{ByteStreams, schema::ProtocolVersion};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use ycoding_ai::{
    llm,
    route::{Protocol, Route},
};

struct Peer {
    input: BufReader<ReadHalf<DuplexStream>>,
    output: WriteHalf<DuplexStream>,
}

impl Peer {
    async fn connect() -> (Client, Self) {
        let (client, peer) = tokio::io::duplex(64 * 1024);
        let (input, output) = tokio::io::split(client);
        let client = Client::open(ByteStreams::new(output.compat_write(), input.compat()))
            .await
            .unwrap();
        let (input, output) = tokio::io::split(peer);
        (
            client,
            Self {
                input: BufReader::new(input),
                output,
            },
        )
    }

    async fn read(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.input.read_line(&mut line).await.unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    async fn send(&mut self, message: Value) {
        self.output
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn respond(&mut self, request: &Value, result: Value) {
        self.send(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            .await;
    }
}

#[tokio::test]
async fn v1_negotiation_rejects_an_unsupported_reply() {
    let (client, mut peer) = Peer::connect().await;
    let agent = async {
        let request = peer.read().await;
        assert_eq!(request["method"], "initialize");
        assert_eq!(request["params"]["protocolVersion"], 1);
        assert_ne!(
            request["params"].pointer("/clientCapabilities/terminal"),
            Some(&json!(true))
        );
        peer.respond(&request, json!({"protocolVersion":2})).await;
    };
    let (response, ()) = tokio::join!(
        client.initialize(schema::InitializeRequest::new(ProtocolVersion::V1)),
        agent
    );
    assert!(response.is_err());
    client.close().await.unwrap();
}

#[tokio::test]
async fn v1_session_and_config_requests_keep_selected_options_and_session_identity() {
    let (client, mut peer) = Peer::connect().await;
    let cwd = std::env::temp_dir();
    let agent = async {
        let initialize = peer.read().await;
        assert_eq!(initialize["method"], "initialize");
        peer.respond(&initialize, json!({"protocolVersion":1}))
            .await;
        let open = peer.read().await;
        assert_eq!(open["method"], "session/new");
        assert_eq!(open["params"], json!({"cwd":cwd,"mcpServers":[]}));
        peer.respond(&open, json!({"sessionId":"fixture-session"}))
            .await;
        for (id, value) in [("model", "first"), ("effort", "low")] {
            let option = peer.read().await;
            assert_eq!(option["method"], "session/set_config_option");
            assert_eq!(
                option["params"],
                json!({"sessionId":"fixture-session","configId":id,"value":value})
            );
            let model = if id == "model" { "first" } else { "changed" };
            peer.respond(&option, json!({"configOptions":[
                {"id":"model","name":"Model","type":"select","currentValue":model,"options":[{"value":model,"name":model}]},
                {"id":"effort","name":"Effort","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"}]}
            ]})).await;
        }
    };
    let configure = async {
        client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .unwrap();
        let opened = client
            .new_session(schema::NewSessionRequest::new(&cwd))
            .await
            .unwrap();
        client
            .configure(
                &opened.session_id,
                &[
                    ("model".into(), "first".into()),
                    ("effort".into(), "low".into()),
                ],
                opened.config_options,
            )
            .await
    };
    let (response, ()) = tokio::join!(configure, agent);
    assert!(response.is_err());
    client.close().await.unwrap();
}

#[tokio::test]
async fn v1_prompt_sends_the_current_user_text_not_a_system_observation() {
    let (client, mut peer) = Peer::connect().await;
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages = vec![
        llm::Message::user("previous input"),
        llm::Message::assistant(vec![llm::Part::Text("previous reply".into())]),
        llm::Message::user("."),
        llm::Message::system("Authoritative current Session state (JSON): fixture"),
    ];
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AcpProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    assert_eq!(
        body["acpSystemUpdates"],
        json!(["Authoritative current Session state (JSON): fixture"])
    );
    let history = body["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] != "system")
        .cloned()
        .collect::<Vec<_>>();
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[1]).unwrap();
    let agent = async {
        let prompt = peer.read().await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "fixture-session");
        let text = prompt["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.contains("previous reply"));
        assert!(text.ends_with("\n\nCurrent user request:\n."), "{text}");
        assert!(!text.contains("Authoritative current Session state"));
        peer.respond(&prompt, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (response, ()) = tokio::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[test]
fn delegation_instructions_name_only_advertised_ycoding_tools() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.push(llm::Message::user("delegate"));
    for name in [None, Some("subagent_control"), Some("subagent")] {
        request.tools = name
            .into_iter()
            .map(|name| llm::ToolDefinition {
                name: name.into(),
                description: "worker inventory".into(),
                input_schema: ycoding_schema::parse_json(r#"{"type":"object","properties":{}}"#)
                    .unwrap(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            })
            .collect();
        let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(
            &AcpProtocol.lower(&request).unwrap(),
        ))
        .unwrap();
        let system = body["prompt"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["role"] == "system")
            .map(|entry| entry["content"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            system.contains("`mcp_ycoding_subagent`"),
            name == Some("subagent"),
            "{system}"
        );
        assert_eq!(
            system.contains("`mcp_ycoding_subagent_control`"),
            name == Some("subagent_control"),
            "{system}"
        );
    }
}

#[tokio::test]
async fn v1_prompt_preserves_text_order_filters_other_sessions_and_maps_stop_reasons() {
    for (stop, finish_reason, error_reason) in [
        ("end_turn", Some("stop"), None),
        ("max_tokens", Some("length"), None),
        ("max_turn_requests", Some("length"), None),
        ("refusal", Some("content-filter"), None),
        (
            "cancelled",
            None,
            Some(ycoding_ai::provider_error::Reason::Interrupted),
        ),
    ] {
        let (mut client, mut peer) = Peer::connect().await;
        let session = "fixture-session".into();
        let mut prompt = send_prompt(
            &client,
            &session,
            &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
            &[0],
        )
        .unwrap();
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh")).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let mut approved = Default::default();
        let agent = async {
            let request = peer.read().await;
            for (session_id, text) in [
                ("fixture-session", "first"),
                ("unrelated-session", "discard"),
                ("fixture-session", "second"),
            ] {
                peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session_id,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}})).await;
            }
            peer.respond(&request, json!({"stopReason":stop})).await;
        };
        let (result, ()) = tokio::join!(
            pump(
                &mut client,
                &mut bridge,
                &mut prompt,
                &session,
                &[],
                &mut approved,
                &tx
            ),
            agent
        );
        let PromptOutcome::Finished {
            text,
            reasoning,
            response,
            context,
        } = result.unwrap()
        else {
            panic!("prompt unexpectedly requested a tool");
        };
        assert!(!reasoning);
        let result = finish_prompt(&tx, text, reasoning, response.unwrap(), context).await;
        let frames = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|part| {
                serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&part.unwrap()))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            frames
                .iter()
                .filter_map(|frame| frame["delta"].as_str())
                .collect::<Vec<_>>(),
            ["first", "second"],
            "{stop}"
        );
        assert_eq!(
            frames.iter().find_map(|frame| frame
                .pointer("/finishReason/unified")
                .and_then(Value::as_str)),
            finish_reason,
            "{stop}"
        );
        assert_eq!(
            result.err().map(|error| error.reason),
            error_reason,
            "{stop}"
        );
        client.close().await.unwrap();
    }
}

#[tokio::test]
async fn v1_cancel_answers_pending_permission_and_closes_only_the_selected_session() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "interrupted-session".into();
    let prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"first"}]})],
        &[0],
    )
    .unwrap();
    let request = peer.read().await;
    peer.send(json!({"jsonrpc":"2.0","id":90,"method":"session/request_permission","params":{"sessionId":"interrupted-session","toolCall":{"toolCallId":"permission-pending"},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"}]}})).await;
    let cancelling = async {
        client.cancel_prompt(&session, prompt).await.unwrap();
        client.close_session(&session).await.unwrap();
        client.close().await.unwrap();
    };
    let agent = async {
        let cancelled = peer.read().await;
        assert_eq!(
            cancelled,
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"interrupted-session"}})
        );
        let permission = peer.read().await;
        assert_eq!(
            permission,
            json!({"jsonrpc":"2.0","id":90,"result":{"outcome":{"outcome":"cancelled"}}})
        );
        peer.respond(&request, json!({"stopReason":"cancelled"}))
            .await;
        let close = peer.read().await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"], json!({"sessionId":"interrupted-session"}));
        peer.send(json!({"jsonrpc":"2.0","id":close["id"],"error":{"code":-32002,"message":"unknown Session"}})).await;
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(cancelling, agent);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn v1_prompt_forwards_thought_chunks_interleaved_with_text_and_ignores_unknown_updates() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
        &[0],
    )
    .unwrap();
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh")).unwrap();
    let (tx, mut rx) = mpsc::channel(32);
    let mut approved = Default::default();
    let agent = async {
        let request = peer.read().await;
        peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"future_experimental_update","payload":123}}})).await;
        for (session_id, used, size) in [
            ("fixture-session", json!(20), 100000),
            ("fixture-session", json!(99), 110000),
            ("other-session", json!(300), 130000),
            ("fixture-session", json!(-1), 140000),
        ] {
            peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session_id,"update":{"sessionUpdate":"usage_update","used":used,"size":size}}})).await;
        }
        for (kind, text) in [
            ("agent_thought_chunk", "plan "),
            ("agent_thought_chunk", "step"),
            ("agent_message_chunk", "hello "),
            ("agent_thought_chunk", "check"),
            ("agent_message_chunk", "world"),
        ] {
            peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":kind,"content":{"type":"text","text":text}}}})).await;
        }
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (result, ()) = tokio::join!(
        pump(
            &mut client,
            &mut bridge,
            &mut prompt,
            &session,
            &[],
            &mut approved,
            &tx
        ),
        agent
    );
    let PromptOutcome::Finished {
        text,
        reasoning,
        response,
        context,
    } = result.unwrap()
    else {
        panic!("prompt unexpectedly requested a tool");
    };
    finish_prompt(&tx, text, reasoning, response.unwrap(), context)
        .await
        .unwrap();
    let parts: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(Result::unwrap)
        .collect();
    let mut parser = AcpProtocol.parser(&llm::Request::new(Route::openai_chat().model("fixture")));
    let events = parts
        .iter()
        .flat_map(|part| parser.push(part).unwrap())
        .collect::<Vec<_>>();
    parser.finish().unwrap();
    let Some(llm::Event::Finish(settlement)) = events.last() else {
        panic!("expected ACP finish event");
    };
    assert_eq!(settlement.usage, None);
    assert_eq!(
        settlement.provider_metadata,
        Some(
            ycoding_schema::parse_json(r#"{"antigravity":{"context":{"used":99,"size":110000}}}"#)
                .unwrap()
        )
    );
    let frames: Vec<Value> = parts
        .iter()
        .map(|part| serde_json::from_str(&ycoding_schema::stringify_json(part)).unwrap())
        .collect();
    assert_eq!(
        frames,
        [
            json!({"type":"reasoning-start","id":"reasoning"}),
            json!({"type":"reasoning-delta","id":"reasoning","delta":"plan "}),
            json!({"type":"reasoning-delta","id":"reasoning","delta":"step"}),
            json!({"type":"reasoning-end","id":"reasoning"}),
            json!({"type":"text-start","id":"text"}),
            json!({"type":"text-delta","id":"text","delta":"hello "}),
            json!({"type":"text-end","id":"text"}),
            json!({"type":"reasoning-start","id":"reasoning"}),
            json!({"type":"reasoning-delta","id":"reasoning","delta":"check"}),
            json!({"type":"reasoning-end","id":"reasoning"}),
            json!({"type":"text-start","id":"text"}),
            json!({"type":"text-delta","id":"text","delta":"world"}),
            json!({"type":"text-end","id":"text"}),
            json!({"type":"finish","finishReason":{"unified":"stop"},"usage":{"inputTokens":{},"outputTokens":{}},"providerMetadata":{"antigravity":{"context":{"used":99,"size":110000}}}}),
        ]
    );
    client.close().await.unwrap();
}

#[tokio::test]
async fn v1_pump_allows_distinct_tool_call_ids_with_identical_name_and_arguments() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let tools = vec![
        json!({"name":"ping","inputSchema":{"type":"object","properties":{"value":{"type":"string"}}}}),
    ];
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
        &[0],
    )
    .unwrap();
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh")).unwrap();
    let (tx, _rx) = mpsc::channel(16);
    let mut approved = Default::default();
    let agent = async {
        let _request = peer.read().await;
        for (req_id, call_id) in [(1, "call-1"), (2, "call-2")] {
            let (name, args) = if req_id == 2 {
                (
                    "call_mcp_tool",
                    json!({"ServerName":"ycoding","ToolName":"ping","Arguments":{"value":"same"}}),
                )
            } else {
                ("mcp_ycoding_ping", json!({"value":"same"}))
            };
            peer.send(json!({
                "jsonrpc":"2.0",
                "id":req_id,
                "method":"session/request_permission",
                "params":{
                    "sessionId":"fixture-session",
                    "toolCall":{"toolCallId":call_id,"name":name,"args":args,"rawInput":args},
                    "options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"}]
                }
            }))
            .await;
            let reply = peer.read().await;
            assert_eq!(
                reply,
                json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
            );
        }
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":3,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"call-1","name":"mcp_ycoding_ping","args":{"value":"same"},"rawInput":{"value":"same"}},
                "options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"}]
            }
        }))
        .await;
    };
    let (result, ()) = tokio::join!(
        pump(
            &mut client,
            &mut bridge,
            &mut prompt,
            &session,
            &tools,
            &mut approved,
            &tx
        ),
        agent
    );
    let error = match result {
        Err(error) => error,
        Ok(_) => panic!("duplicate toolCallId should fail"),
    };
    assert!(
        error.message.contains("duplicate tool permission request"),
        "{}",
        error.message
    );
    client.close().await.unwrap();
}

#[tokio::test]
async fn v1_observe_capacity_handles_agy_usage_update_ordering() {
    let initial_session = || -> schema::NewSessionResponse {
        serde_json::from_value(json!({
            "sessionId": "fixture-session",
            "configOptions": [
                {
                    "id": "model",
                    "name": "Model",
                    "type": "select",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                        {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                        {"value": "claude-opus-5-5", "name": "Claude Opus 5.5"}
                    ]
                },
                {
                    "id": "thought_level",
                    "name": "Thought level",
                    "type": "select",
                    "currentValue": "high",
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "high", "name": "High"}
                    ]
                }
            ]
        }))
        .unwrap()
    };
    let config_update = |model: &str, thought: &str| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "fixture-session",
                "update": {
                    "sessionUpdate": "config_option_update",
                    "configOptions": [
                        {"id":"model","name":"Model","type":"select","currentValue":model,"options":[{"value":model,"name":model}]},
                        {"id":"thought_level","name":"Thought level","type":"select","currentValue":thought,"options":[{"value":thought,"name":thought}]}
                    ]
                }
            }
        })
    };
    let usage_update = |size: u64| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "fixture-session",
                "update": {
                    "sessionUpdate": "usage_update",
                    "size": size,
                    "used": 0
                }
            }
        })
    };

    // (a) Initial usage_update before config_option_update, unknown sessionUpdate,
    // no second usage_update when only thought_level changes.
    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = initial_session();
        let options = vec![
            ("model".into(), "gemini-4-neon".into()),
            ("thought_level".into(), "low".into()),
        ];
        let agent = async {
            peer.send(usage_update(1_048_576)).await;
            peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"unknown_future_update","x":1}}})).await;
            peer.send(config_update("gemini-4-neon", "low")).await;
        };
        let (size, ()) = tokio::join!(
            super::super::observe_capacity(&mut client, &session, &options),
            agent
        );
        assert_eq!(size.unwrap(), 1_048_576);
        client.close().await.unwrap();
    }

    // (b) Same-size model switch: initial usage_update before config_option_update,
    // no second usage_update emitted -> returns initial size after settle window.
    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = initial_session();
        let options = vec![
            ("model".into(), "gemini-4-carbon".into()),
            ("thought_level".into(), "low".into()),
        ];
        let agent = async {
            peer.send(usage_update(1_048_576)).await;
            peer.send(config_update("gemini-4-carbon", "high")).await;
            peer.send(config_update("gemini-4-carbon", "low")).await;
        };
        let (size, ()) = tokio::join!(
            super::super::observe_capacity(&mut client, &session, &options),
            agent
        );
        assert_eq!(size.unwrap(), 1_048_576);
        client.close().await.unwrap();
    }

    // (c) Model switch changing size 1048576 -> 1000000 followed by thought_level
    // (no usage_update on thought_level) -> returns 1000000.
    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = initial_session();
        let options = vec![
            ("model".into(), "claude-opus-5-5".into()),
            ("thought_level".into(), "low".into()),
        ];
        let agent = async {
            peer.send(usage_update(1_048_576)).await;
            peer.send(config_update("claude-opus-5-5", "high")).await;
            peer.send(usage_update(1_000_000)).await;
            peer.send(config_update("claude-opus-5-5", "low")).await;
        };
        let (size, ()) = tokio::join!(
            super::super::observe_capacity(&mut client, &session, &options),
            agent
        );
        assert_eq!(size.unwrap(), 1_000_000);
        client.close().await.unwrap();
    }

    // (d) Delayed post-model usage_update arriving during the settle window overrides initial size.
    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = initial_session();
        let options = vec![
            ("model".into(), "claude-opus-5-5".into()),
            ("thought_level".into(), "low".into()),
        ];
        let agent = async {
            peer.send(usage_update(1_048_576)).await;
            peer.send(config_update("claude-opus-5-5", "high")).await;
            peer.send(config_update("claude-opus-5-5", "low")).await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            peer.send(usage_update(1_000_000)).await;
        };
        let (size, ()) = tokio::join!(
            super::super::observe_capacity(&mut client, &session, &options),
            agent
        );
        assert_eq!(size.unwrap(), 1_000_000);
        client.close().await.unwrap();
    }
}

#[tokio::test]
async fn v1_pump_declines_native_agent_tools_and_keeps_the_turn() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
        &[0],
    )
    .unwrap();
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh")).unwrap();
    let (tx, _rx) = mpsc::channel(16);
    let mut approved = Default::default();
    let agent = async {
        let request = peer.read().await;
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":7,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"native-1","name":"run_command","kind":"execute","args":{"CommandLine":"ls -la"},"rawInput":{"CommandLine":"ls -la"}},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":7,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
        );
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":8,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"native-2","name":"invoke_subagent"},
                "options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"always-deny","name":"Always deny","kind":"reject_always"}]
            }
        })).await;
        let declined = peer.read().await;
        assert_eq!(declined["id"], 8);
        assert_eq!(declined["error"]["code"], -32800);
        assert!(declined.get("result").is_none());
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (result, ()) = tokio::join!(
        pump(
            &mut client,
            &mut bridge,
            &mut prompt,
            &session,
            &[],
            &mut approved,
            &tx
        ),
        agent
    );
    assert!(matches!(
        result,
        Ok(PromptOutcome::Finished {
            response: Ok(PromptResponse {
                stop_reason: schema::StopReason::EndTurn,
                ..
            }),
            ..
        })
    ));
    client.close().await.unwrap();
}
