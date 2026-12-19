use super::{
    AcpProtocol, Body, Bridge, Client, PermissionAction, PromptOutcome, PromptResponse, Proposal,
    Resume, ResumeContext, Sample, Sampling, Selection, build_session_request, close_blocks, emit,
    finish, finish_prompt, outgoing, prompt_rejection, pump, resume_state, send_prompt,
    tool_results,
};
use crate::exec::CancellationToken;
use crate::resources::downstream::{
    ANTIGRAVITY_DOWNSTREAM_CONTRACT, MediaBlock, NameMap, PendingBatch, ProviderKind,
    ToolResultPayload,
};
use agent_client_protocol::v1::schema;
use agent_client_protocol::{ByteStreams, schema::ProtocolVersion};
use futures_channel::{mpsc, oneshot};
use futures_util::{AsyncBufReadExt, AsyncWriteExt, Stream, io::BufReader, ready};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use ycoding_ai::{
    llm,
    route::{Protocol, Route},
};
use ycoding_schema::{JsonValue, LosslessString};

struct DuplexReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl futures_util::io::AsyncRead for DuplexReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            if self.pos < self.buf.len() {
                let available = &self.buf[self.pos..];
                let n = available.len().min(buf.len());
                buf[..n].copy_from_slice(&available[..n]);
                self.pos += n;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Poll::Ready(Ok(n));
            }
            if self.eof {
                return Poll::Ready(Ok(0));
            }
            match Pin::new(&mut self.rx).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.eof = true;
                    return Poll::Ready(Ok(0));
                }
                Poll::Ready(Some(chunk)) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
            }
        }
    }
}

struct DuplexWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

impl futures_util::io::AsyncWrite for DuplexWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.tx.poll_ready(cx))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "duplex closed"))?;
        self.tx
            .start_send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "duplex closed"))?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.tx.close_channel();
        Poll::Ready(Ok(()))
    }
}

struct Peer {
    input: BufReader<DuplexReader>,
    output: DuplexWriter,
}

impl Peer {
    async fn connect() -> (Client, Self) {
        let (c2p_tx, c2p_rx) = mpsc::channel(64);
        let (p2c_tx, p2c_rx) = mpsc::channel(64);
        let client_writer = DuplexWriter { tx: c2p_tx };
        let client_reader = DuplexReader {
            rx: p2c_rx,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        };
        let client = Client::open(ByteStreams::new(client_writer, client_reader))
            .await
            .unwrap();
        let peer_reader = DuplexReader {
            rx: c2p_rx,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        };
        let peer_writer = DuplexWriter { tx: p2c_tx };
        (
            client,
            Self {
                input: BufReader::new(peer_reader),
                output: peer_writer,
            },
        )
    }

    async fn negotiate(&mut self, client: &Client, capabilities: Value) {
        let agent = async {
            let init = self.read().await;
            assert_eq!(init["method"], "initialize");
            self.respond(&init,json!({"protocolVersion":1,"agentCapabilities":{"promptCapabilities":capabilities}})).await;
        };
        let (reply, ()) = futures_util::join!(
            client.initialize(schema::InitializeRequest::new(ProtocolVersion::V1)),
            agent
        );
        reply.unwrap();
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
        self.output.flush().await.unwrap();
    }

    async fn respond(&mut self, request: &Value, result: Value) {
        self.send(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            .await;
    }
}

#[compio::test]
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
    let (response, ()) = futures_util::join!(
        client.initialize(schema::InitializeRequest::new(ProtocolVersion::V1)),
        agent
    );
    assert!(response.is_err());
    client.close().await.unwrap();
}

#[compio::test]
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
    let (response, ()) = futures_util::join!(configure, agent);
    assert!(response.is_err());
    client.close().await.unwrap();
}

#[compio::test]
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
    let (response, ()) = futures_util::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[compio::test]
async fn antigravity_media_wire_negotiates_audio_and_embedded_resources() {
    let (client, mut peer) = Peer::connect().await;
    peer.negotiate(&client, json!({"audio":true,"embeddedContext":true}))
        .await;
    let history = [json!({"role":"user","content":[
        {"type":"text","text":"Compare"},
        {"type":"file","mediaType":"audio/wav","data":"UklGRg=="},
        {"type":"file","mediaType":"video/mp4","data":"AAAAEGZ0eXBpc29t"},
        {"type":"file","mediaType":"application/pdf","data":"JVBERi0xLjQ="}
    ]})];
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[0]).unwrap();
    let agent = async {
        let prompt = peer.read().await;
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(
            blocks[1],
            json!({"type":"audio","mimeType":"audio/wav","data":"UklGRg=="})
        );
        for (index, mime, blob) in [
            (2, "video/mp4", "AAAAEGZ0eXBpc29t"),
            (3, "application/pdf", "JVBERi0xLjQ="),
        ] {
            assert_eq!(blocks[index]["type"], "resource");
            let resource = &blocks[index]["resource"];
            assert_eq!(resource["mimeType"], mime);
            assert_eq!(resource["blob"], blob);
            assert!(resource["uri"].as_str().unwrap().starts_with("urn:"));
        }
        assert_ne!(blocks[2]["resource"]["uri"], blocks[3]["resource"]["uri"]);
        peer.respond(&prompt, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (reply, ()) = futures_util::join!(prompt, agent);
    reply.unwrap();
    let replay = [
        history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"Compared"}]}),
        json!({"role":"user","content":[{"type":"text","text":"Next"}]}),
    ];
    let next = send_prompt(&client, &"fixture-session".into(), &replay, &[1]).unwrap();
    let agent = async {
        let prompt = peer.read().await;
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        let text = blocks[0]["text"].as_str().unwrap();
        assert!(text.contains("application/pdf") && text.contains("Compared"));
        for original in ["UklGRg==", "AAAAEGZ0eXBpc29t", "JVBERi0xLjQ="] {
            assert!(!text.contains(original));
        }
        peer.respond(&prompt, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (reply, ()) = futures_util::join!(next, agent);
    reply.unwrap();
    let invalid = [
        json!({"role":"user","content":[{"type":"file","mediaType":"audio/wav","data":"not!base64"}]}),
    ];
    assert!(send_prompt(&client, &"fixture-session".into(), &invalid, &[0]).is_err());
    client.close().await.unwrap();
}

#[compio::test]
async fn antigravity_media_capabilities_are_independent() {
    for (caps, mime) in [
        (json!({"audio": true}), "video/mp4"),
        (json!({"audio": true}), "application/pdf"),
        (json!({"embeddedContext": true}), "audio/wav"),
    ] {
        let (client, mut peer) = Peer::connect().await;
        peer.negotiate(&client, caps).await;
        let history =
            [json!({"role":"user","content":[{"type":"file","mediaType":mime,"data":"YQ=="}]})];
        assert!(send_prompt(&client, &"fixture-session".into(), &history, &[0]).is_err());
        client.close().await.unwrap();
    }
}

#[test]
fn antigravity_media_invalid_params_are_not_retryable_provider_failures() {
    let error = super::classify_prompt_error(agent_client_protocol::Error::invalid_params());
    assert_eq!(
        error.reason,
        ycoding_ai::provider_error::Reason::InvalidRequest
    );
    assert_eq!(error.should_retry, Some(false));
}

#[compio::test]
async fn antigravity_bridge_does_not_send_session_secrets_to_known_affected_versions() {
    for version in ["1.5.25", "1.5.26", "1.5.27", "unknown"] {
        let (client, mut peer) = Peer::connect().await;
        let agent = async {
            let init = peer.read().await;
            peer.respond(
                &init,
                json!({"protocolVersion":1,"agentInfo":{"name":"agy","version":version},"agentCapabilities":{"promptCapabilities":{"embeddedContext":true}}}),
            )
            .await;
        };
        let (response, ()) = futures_util::join!(
            client.initialize(schema::InitializeRequest::new(ProtocolVersion::V1)),
            agent
        );
        let initialized = response.unwrap();
        assert_eq!(
            client.prompt_capabilities().embedded_context,
            matches!(version, "1.5.27" | "unknown")
        );
        let relay = crate::resources::provider_mcp::Relay {
            command: "/bin/sh".into(),
            args: Vec::new(),
            env: vec![("DUMMY".into(), "synthetic".into())],
        };
        let cwd = std::env::temp_dir();
        let request = build_session_request(&cwd, &initialized, Some(&relay), "fixture", &[]);
        let request = if version == "1.5.25" {
            assert!(request.unwrap_err().message.contains("1.5.26"));
            build_session_request(&cwd, &initialized, None, "fixture", &[]).unwrap()
        } else {
            request.unwrap()
        };
        let agent = async {
            let open = peer.read().await;
            assert_eq!(open["method"], "session/new");
            let params = &open["params"];
            if version == "1.5.25" {
                assert_eq!(params["mcpServers"], json!([]));
                assert!(
                    params
                        .pointer("/_meta/antigravity/eagerMcpServers")
                        .is_none()
                );
                assert!(!params.to_string().contains("synthetic"));
            } else {
                assert_eq!(params["mcpServers"][0]["env"][0]["value"], "synthetic");
            }
            peer.respond(&open, json!({"sessionId":"fixture-session"}))
                .await;
        };
        let (reply, ()) = futures_util::join!(client.new_session(request), agent);
        reply.unwrap();
        client.close().await.unwrap();
    }
}

#[compio::test]
async fn v1_prompt_carries_user_images_as_image_blocks_when_negotiated() {
    let (client, mut peer) = Peer::connect().await;
    peer.negotiate(&client, json!({"image":true})).await;
    let history = [json!({"role":"user","content":[
        {"type":"text","text":"What is in this picture?"},
        {"type":"file","mediaType":"image/png","data":"aGVsbG8="},
    ]})];
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[0]).unwrap();
    let agent = async {
        let prompt = peer.read().await;
        let blocks = prompt["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert_eq!(blocks[0]["type"], "text");
        assert!(
            blocks[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("What is in this picture?")
        );
        assert_eq!(
            blocks[1],
            json!({"type":"image","data":"aGVsbG8=","mimeType":"image/png"})
        );
        peer.respond(&prompt, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (response, ()) = futures_util::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_prompt_with_image_names_the_missing_capability() {
    let (client, _peer) = Peer::connect().await;
    let history = [json!({"role":"user","content":[
        {"type":"text","text":"What is in this picture?"},
        {"type":"file","mediaType":"image/png","data":"aGVsbG8="},
    ]})];
    let error = send_prompt(&client, &"fixture-session".into(), &history, &[0])
        .err()
        .expect("image input without the negotiated capability is refused");
    assert_eq!(
        error.message,
        "ACP provider session failed: the provider did not negotiate image prompts"
    );
    client.close().await.unwrap();
}

#[test]
fn prompt_rejection_marker_classifies_each_local_branch_without_content() {
    let secret = "SECRET-PAYLOAD-7f3a";
    let text = |value: &str| json!({"type":"text","text":value});
    let image = || json!({"type":"file","mediaType":"image/png","data":secret});
    let other = || json!({"type":"reasoning","text":secret});
    let user = |parts: Vec<Value>| json!({"role":"user","content":parts});
    let cases = [
        (vec![user(vec![text(secret)])], vec![0], true, None),
        (
            vec![user(vec![text(secret)])],
            vec![],
            false,
            Some(
                "branch=no_current_input last=user selected=0 users=1 order= images_negotiated=false",
            ),
        ),
        (
            vec![
                user(vec![text(secret)]),
                json!({"role":"assistant","content":[text(secret)]}),
            ],
            vec![0],
            true,
            Some(
                "branch=last_role last=assistant selected=1 users=1 order=t images_negotiated=true",
            ),
        ),
        (
            vec![user(vec![text(secret), image(), other()])],
            vec![0],
            false,
            Some(
                "branch=unreadable_part last=user selected=1 users=1 order=tio images_negotiated=false",
            ),
        ),
        (
            vec![user(vec![text(secret)])],
            vec![0, 3],
            true,
            Some(
                "branch=selection_unmatched last=user selected=2 users=1 order=t images_negotiated=true",
            ),
        ),
        (
            vec![user(vec![text("  ")])],
            vec![0],
            true,
            Some("branch=empty_text last=user selected=1 users=1 order=t images_negotiated=true"),
        ),
        (
            vec![json!({"role":"system","content":secret})],
            vec![0],
            true,
            Some("branch=last_role last=other selected=1 users=0 order= images_negotiated=true"),
        ),
        (
            vec![user(vec![text(secret), image()])],
            vec![0],
            false,
            Some(
                "branch=images_not_negotiated last=user selected=1 users=1 order=ti images_negotiated=false",
            ),
        ),
        (
            vec![user(vec![
                json!({"type":"file","mediaType":"image/png","data":""}),
            ])],
            vec![0],
            true,
            Some(
                "branch=unreadable_part last=user selected=1 users=1 order=o images_negotiated=true",
            ),
        ),
        (
            vec![],
            vec![0],
            true,
            Some("branch=no_history last=none selected=1 users=0 order= images_negotiated=true"),
        ),
    ];
    for (history, inputs, negotiated, expected) in cases {
        let marker =
            prompt_rejection(&history, &inputs, negotiated).map(|marker| marker.to_string());
        let expected = expected.map(|shape| format!("method=session/prompt protocol=v1 {shape}"));
        assert_eq!(marker, expected, "{history:?}");
        assert!(!marker.unwrap_or_default().contains(secret));
    }
}

#[compio::test]
async fn v1_prompt_rejects_unsupported_content_and_invalid_shapes_with_clear_local_errors() {
    let (client, mut peer) = Peer::connect().await;
    peer.negotiate(&client, json!({"image":true})).await;
    let cases = [
        (
            vec![json!({"role":"user","content":[
                {"type":"text","text":"Read this attachment"},
                {"type":"file","mediaType":"application/pdf","data":"JVBERi0xLjQ="}
            ]})],
            vec![0],
            "ACP provider session failed: user message contains unsupported content",
        ),
        (
            vec![json!({"role":"user","content":[
                {"type":"file","mediaType":"image/png","data":""}
            ]})],
            vec![0],
            "ACP provider session failed: user message contains unsupported content",
        ),
        (
            vec![json!({"role":"user","content":[{"type":"text","text":"   \n\t"}]})],
            vec![0],
            "ACP provider session failed: user message is empty",
        ),
        (
            vec![
                json!({"role":"user","content":[{"type":"text","text":"hello"}]}),
                json!({"role":"assistant","content":[{"type":"text","text":"done"}]}),
            ],
            vec![0],
            "ACP provider session failed: conversation does not end with user input or tool results",
        ),
        (
            vec![json!({"role":"user","content":[{"type":"text","text":"hello"}]})],
            vec![],
            "ACP provider session failed: missing current user input",
        ),
        (
            vec![],
            vec![0],
            "ACP provider session failed: conversation history is empty",
        ),
    ];
    for (history, inputs, expected) in cases {
        let error = send_prompt(&client, &"fixture-session".into(), &history, &inputs)
            .err()
            .expect("invalid or unsupported prompt must be rejected locally");
        assert_eq!(error.message, expected, "{history:?}");
    }
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_prompt_supports_compacted_checkpoint_with_restored_skills_and_tool_results() {
    let (client, mut peer) = Peer::connect().await;
    let history = [
        json!({"role":"user","content":[{"type":"text","text":"<conversation-checkpoint>\nSummary of objective\n</conversation-checkpoint>"}]}),
        json!({"role":"user", "ycodingPromptContext":true, "content":[{"type":"text","text":"<skill name=\"rust-developer\">Use targeted tests</skill>"}]}),
        json!({"role":"assistant","content":[{"type":"tool-call","toolCallId":"call_1","toolName":"read","input":{"path":"a.rs"}}]}),
        json!({"role":"tool","content":[{"type":"tool-result","toolCallId":"call_1","toolName":"read","output":{"type":"text","value":"fn main() {}"}}]}),
    ];
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[0]).unwrap();
    let agent = async {
        let prompt = peer.read().await;
        let text = prompt["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.contains("rust-developer"), "{text}");
        assert!(text.contains("fn main() {}"), "{text}");
        assert!(!text.contains("ycodingPromptContext"), "{text}");
        assert!(
            text.contains("Current user request:\n<conversation-checkpoint>"),
            "{text}"
        );
        peer.respond(&prompt, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (response, ()) = futures_util::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[test]
fn lowering_marks_history_context_without_marking_user_input() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.extend([
        llm::Message::user("Current question"),
        llm::Message::context("Restored skill"),
    ]);
    let body = super::AcpProtocol.lower(&request).unwrap();
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(&body)).unwrap();
    let history = body["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] == "user")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(history[0][super::PROMPT_CONTEXT], Value::Null);
    assert_eq!(history[1][super::PROMPT_CONTEXT], true);
    assert!(prompt_rejection(&history, &[0], true).is_none());
}

#[test]
fn delegation_instructions_name_only_advertised_ycoding_tools() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.push(llm::Message::user("delegate"));
    for name in [
        None,
        Some("subagent_control"),
        Some("subagent"),
        Some("skill"),
    ] {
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
        assert!(system.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT), "{system}");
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
        assert_eq!(
            system.contains("`mcp_ycoding_skill`"),
            name == Some("skill"),
            "{system}"
        );
    }
}

#[compio::test]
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
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
            .await
            .unwrap();
        let (tx, rx) = async_channel::bounded(16);
        let mut approved = Default::default();
        let mut provider_tools = super::ProviderTools::default();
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
        let name_map = NameMap::default();
        let (result, ()) = futures_util::join!(
            pump(
                &mut client,
                Some(&mut bridge),
                &mut prompt,
                &session,
                &[],
                &name_map,
                &mut approved,
                &mut provider_tools,
                &tx
            ),
            agent
        );
        let PromptOutcome::Finished {
            text,
            reasoning,
            answered,
            response,
            context,
        } = result.unwrap()
        else {
            panic!("prompt unexpectedly requested a tool");
        };
        assert!(!reasoning);
        assert!(answered);
        let result = finish_prompt(&tx, text, reasoning, response, context).await;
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

#[compio::test]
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
    crate::exec::timeout(std::time::Duration::from_secs(3), async {
        futures_util::join!(cancelling, agent);
    })
    .await
    .unwrap();
}

#[compio::test]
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
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
        .await
        .unwrap();
    let (tx, rx) = async_channel::bounded(32);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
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
    let name_map = NameMap::default();
    let (result, ()) = futures_util::join!(
        pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &[],
            &name_map,
            &mut approved,
            &mut provider_tools,
            &tx
        ),
        agent
    );
    let PromptOutcome::Finished {
        text,
        reasoning,
        answered,
        response,
        context,
    } = result.unwrap()
    else {
        panic!("prompt unexpectedly requested a tool");
    };
    assert!(answered);
    finish_prompt(&tx, text, reasoning, response, context)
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

#[compio::test]
async fn v1_prompt_usage_counts_thoughts_beside_output_and_keeps_each_valid_field() {
    async fn settle(usage: Value) -> Option<llm::Usage> {
        let (tx, rx) = async_channel::bounded(4);
        let response: PromptResponse =
            serde_json::from_value(json!({"stopReason":"end_turn","usage":usage})).unwrap();
        finish_prompt(&tx, false, false, Ok(response), None)
            .await
            .unwrap();
        let mut parser =
            AcpProtocol.parser(&llm::Request::new(Route::openai_chat().model("fixture")));
        let events = parser.push(&rx.recv().await.unwrap().unwrap()).unwrap();
        let Some(llm::Event::Finish(finish)) = events.last() else {
            panic!("expected ACP finish event");
        };
        finish.usage.clone()
    }
    let reported = settle(json!({"inputTokens":212504,"cachedReadTokens":2238922,"outputTokens":4548,"thoughtTokens":7917,"totalTokens":2463891}))
        .await
        .unwrap();
    assert_eq!(
        (
            reported.input_tokens,
            reported.non_cached_input_tokens,
            reported.cache_read_input_tokens,
            reported.cache_write_input_tokens,
            reported.output_tokens,
            reported.reasoning_tokens,
            reported.visible_output_tokens(),
        ),
        (
            Some(2451426.0),
            Some(212504.0),
            Some(2238922.0),
            None,
            Some(12465.0),
            Some(7917.0),
            4548.0
        )
    );
    let partial = settle(json!({"inputTokens":-1,"cachedReadTokens":20,"cachedWriteTokens":"5","outputTokens":8,"thoughtTokens":3}))
        .await
        .unwrap();
    assert_eq!(
        (
            partial.cache_read_input_tokens,
            partial.cache_write_input_tokens,
            partial.non_cached_input_tokens,
            partial.reasoning_tokens,
            partial.visible_output_tokens(),
        ),
        (Some(20.0), None, None, Some(3.0), 8.0)
    );
    let without_thoughts = settle(json!({"inputTokens":10,"outputTokens":4,"thoughtTokens":null}))
        .await
        .unwrap();
    assert_eq!(
        (
            without_thoughts.input_tokens,
            without_thoughts.output_tokens,
            without_thoughts.reasoning_tokens
        ),
        (Some(10.0), Some(4.0), None)
    );
    assert_eq!(
        settle(json!({"inputTokens":"x","outputTokens":-2})).await,
        None
    );
    assert_eq!(settle(Value::Null).await, None);
}

#[compio::test]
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
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
        .await
        .unwrap();
    let (tx, _rx) = async_channel::bounded(16);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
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
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["ping"]).unwrap();
    let (result, ()) = futures_util::join!(
        pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut approved,
            &mut provider_tools,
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

#[compio::test]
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
            peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","used":-1,"size":42}}})).await;
            peer.send(usage_update(1_048_576)).await;
            peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"unknown_future_update","x":1}}})).await;
            peer.send(config_update("gemini-4-neon", "low")).await;
        };
        let (size, ()) = futures_util::join!(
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
        let (size, ()) = futures_util::join!(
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
        let (size, ()) = futures_util::join!(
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
            crate::exec::sleep(std::time::Duration::from_millis(25)).await;
            peer.send(usage_update(1_000_000)).await;
        };
        let (size, ()) = futures_util::join!(
            super::super::observe_capacity(&mut client, &session, &options),
            agent
        );
        assert_eq!(size.unwrap(), 1_000_000);
        client.close().await.unwrap();
    }
}

#[compio::test]
async fn v1_pump_rejects_native_external_mcp_and_unauthorized_bridged_tools() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
        &[0],
    )
    .unwrap();
    let tools = [json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
        .await
        .unwrap();
    let (tx, _rx) = async_channel::bounded(16);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
    let agent = async {
        let request = peer.read().await;
        for (req_id, call) in [
            (
                7,
                json!({
                    "toolCallId":"native-1",
                    "name":"run_command",
                    "kind":"execute",
                    "args":{"CommandLine":"ls -la"},
                    "rawInput":{"CommandLine":"ls -la"}
                }),
            ),
            (
                8,
                json!({
                    "toolCallId":"native-read",
                    "name":"read_file",
                    "args":{"Path":"/tmp/demo.txt"},
                    "rawInput":{"Path":"/tmp/demo.txt"}
                }),
            ),
            (
                10,
                json!({
                    "toolCallId":"other-mcp",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"other","ToolName":"read","Arguments":{}},
                    "rawInput":{"ServerName":"other","ToolName":"read","Arguments":{}}
                }),
            ),
            (
                11,
                json!({
                    "toolCallId":"app-mcp",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}},
                    "rawInput":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}}
                }),
            ),
            (
                13,
                json!({
                    "toolCallId":"other-res",
                    "name":"read_resource",
                    "args":{"ServerName":"other","Uri":"skill://other/SKILL.md"},
                    "rawInput":{"ServerName":"other","Uri":"skill://other/SKILL.md"}
                }),
            ),
        ] {
            peer.send(json!({
                "jsonrpc":"2.0",
                "id":req_id,
                "method":"session/request_permission",
                "params":{
                    "sessionId":"fixture-session",
                    "toolCall":call,
                    "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
                }
            }))
            .await;
            assert_eq!(
                peer.read().await,
                json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
            );
        }
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":14,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{
                    "toolCallId":"ycoding-res",
                    "name":"read_resource",
                    "args":{"ServerName":"ycoding_9d26fff8","Uri":"skill://ycoding-tools/references/TOOLS.md"},
                    "rawInput":{"ServerName":"ycoding_9d26fff8","Uri":"skill://ycoding-tools/references/TOOLS.md"}
                },
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":14,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
        );
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":12,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"malformed-native","name":"invoke_subagent"},
                "options":[{"optionId":"allow-always","name":"Allow always","kind":"allow_always"},{"optionId":"always-deny","name":"Always deny","kind":"reject_always"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":12,"result":{"outcome":{"outcome":"selected","optionId":"always-deny"}}})
        );
        for (req_id, call) in [
            (
                9,
                json!({
                    "toolCallId":"unauth-1",
                    "name":"mcp_ycoding_write",
                    "args":{"path":"a"},
                    "rawInput":{"path":"a"}
                }),
            ),
            (
                13,
                json!({
                    "toolCallId":"unauth-2",
                    "name":"mcp_ycoding_9d26fff8_shell",
                    "args":{"command":"id"},
                    "rawInput":{"command":"id"}
                }),
            ),
            (
                14,
                json!({
                    "toolCallId":"unauth-3",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"ycoding","ToolName":"write","Arguments":{"path":"a"}},
                    "rawInput":{"ServerName":"ycoding","ToolName":"write","Arguments":{"path":"a"}}
                }),
            ),
            (
                15,
                json!({
                    "toolCallId":"unauth-4",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"ycoding_9d26fff8","ToolName":"shell","Arguments":{"command":"id"}},
                    "rawInput":{"ServerName":"ycoding_9d26fff8","ToolName":"shell","Arguments":{"command":"id"}}
                }),
            ),
        ] {
            peer.send(json!({
                "jsonrpc":"2.0",
                "id":req_id,
                "method":"session/request_permission",
                "params":{
                    "sessionId":"fixture-session",
                    "toolCall":call,
                    "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
                }
            }))
            .await;
            assert_eq!(
                peer.read().await,
                json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
            );
        }
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (result, ()) = futures_util::join!(
        pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut approved,
            &mut provider_tools,
            &tx
        ),
        agent
    );
    assert!(matches!(
        result,
        Ok(PromptOutcome::Finished {
            answered: false,
            response: Ok(PromptResponse {
                stop_reason: schema::StopReason::EndTurn,
                ..
            }),
            ..
        })
    ));
    assert!(!approved.has_pending());
    client.close().await.unwrap();
}

#[test]
fn unanswered_assistant_tail_keeps_the_current_input_promptable() {
    let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}]});
    let provider_result = json!({"role":"assistant","content":[
        {"type":"tool-call","toolCallId":"p1","toolName":"read","providerExecuted":true,"input":{}},
        {"type":"tool-result","toolCallId":"p1","toolName":"read","providerExecuted":true,"output":{"type":"text","value":"ok"}}
    ]});
    let reasoning_only =
        json!({"role":"assistant","content":[{"type":"reasoning","text":"thinking"}]});
    let answered = json!({"role":"assistant","content":[
        {"type":"tool-result","toolCallId":"p1","toolName":"read","output":{"type":"text","value":"ok"}},
        {"type":"text","text":"done"}
    ]});

    for tail in [&provider_result, &reasoning_only] {
        let history = vec![user("Inspect"), tail.clone()];
        assert!(prompt_rejection(&history, &[0], true).is_none(), "{tail}");
        let prompt =
            super::current_user_prompt(&history, &[0], super::user_prompt_text, usize::MAX)
                .expect("an unanswered assistant tail still needs a reply");
        assert!(prompt.contains("Inspect"), "{prompt}");
    }

    let history = vec![user("Inspect"), provider_result.clone()];
    assert!(prompt_rejection(&history, &[], true).is_some());

    let settled = vec![user("Inspect"), answered];
    assert!(prompt_rejection(&settled, &[0], true).is_some());
    assert!(
        super::current_user_prompt(&settled, &[0], super::user_prompt_text, usize::MAX).is_none()
    );

    let superseded = vec![
        user("Old"),
        provider_result.clone(),
        user("New"),
        provider_result,
    ];
    assert!(prompt_rejection(&superseded, &[0], true).is_some());
    assert!(prompt_rejection(&superseded, &[1], true).is_none());
}

#[test]
fn superseded_input_cannot_start_a_fresh_or_reused_prompt() {
    let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}]});
    let previous = vec![user("Previous turn")];
    let selection = Selection::default();
    let pending = PendingBatch::default();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &[]).unwrap();
    let context = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &json!([]),
        selection: &selection.options,
        history: &previous,
        pending: &pending,
        name_map: &name_map,
        deferred_context: false,
    };
    let mut history = vec![
        previous[0].clone(),
        user("Older request"),
        user("Latest request"),
    ];
    assert!(matches!(
        resume_state(&context, "sys", &[], &[], None, &selection, &history, &[1]).unwrap(),
        Resume::Fresh(_)
    ));
    assert!(prompt_rejection(&history, &[1], true).is_some());
    assert!(prompt_rejection(&history, &[2], true).is_none());

    history.push(json!({"role":"tool","content":[]}));
    assert!(prompt_rejection(&history, &[1], true).is_some());
    assert!(prompt_rejection(&history, &[2], true).is_none());
    let context = json!({"role":"user", "ycodingPromptContext":true, "content":[{"type":"text","text":"A restored note"}]});
    history.push(context.clone());
    assert!(prompt_rejection(&history, &[1], true).is_some());
    assert!(prompt_rejection(&history, &[2], true).is_none());
    history
        .push(json!({"role":"assistant", "content":[{"type":"text","text":"Already answered"}]}));
    history.push(context);
    assert!(prompt_rejection(&history, &[2], true).is_some());
}

#[test]
fn current_user_prompt_supports_post_tool_recovery_history() {
    let history = vec![
        json!({"role":"user","content":[{"type":"text","text":"Inspect the config"}]}),
        json!({"role":"assistant","content":[{"type":"tool-call","toolCallId":"call_1","toolName":"read","input":{"path":"a.txt"}}]}),
        json!({"role":"tool","content":[{"type":"tool-result","toolCallId":"call_1","toolName":"read","output":{"type":"text","value":"ok"}}]}),
    ];
    let prompt = super::current_user_prompt(&history, &[0], super::user_prompt_text, usize::MAX)
        .expect("post-tool history should build a recovery prompt");
    assert!(prompt.contains("Inspect the config"), "{prompt}");
    assert!(prompt.contains("call_1"), "{prompt}");
    assert!(prompt.contains("\"role\":\"tool\""), "{prompt}");

    let bounded = super::current_user_prompt(&history, &[0], super::user_prompt_text, 1_000)
        .expect("post-tool history should build a bounded recovery prompt");
    assert_eq!(bounded.matches("Inspect the config").count(), 1);
    assert!(bounded.contains("call_1"));

    let assistant_tail = vec![
        json!({"role":"user","content":[{"type":"text","text":"Inspect the config"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"partial"}]}),
    ];
    assert!(
        super::current_user_prompt(&assistant_tail, &[0], super::user_prompt_text, usize::MAX)
            .is_none()
    );
    assert!(
        super::current_user_prompt(&history, &[], super::user_prompt_text, usize::MAX).is_none()
    );
}

#[test]
fn current_user_prompt_keeps_the_request_and_newest_history_within_the_byte_limit() {
    let mut history = (0..40)
        .flat_map(|turn| {
            [
                json!({"role":"user","content":[{"type":"text","text":format!("question {turn} {}", "q".repeat(5_000))}]}),
                json!({"role":"assistant","content":[{"type":"text","text":format!("answer {turn} {}", "a".repeat(5_000))}]}),
            ]
        })
        .collect::<Vec<_>>();
    history
        .push(json!({"role":"user","content":[{"type":"text","text":"Fix the truncated prompt"}]}));
    let limit = 50_000;

    let prompt = super::current_user_prompt(&history, &[40], super::user_prompt_text, limit)
        .expect("oversized history should still build a prompt");

    assert!(prompt.len() <= limit, "{} > {limit}", prompt.len());
    assert!(prompt.ends_with("Current user request:\nFix the truncated prompt"));
    assert!(!prompt.contains("messages were omitted"));
    let (_, rest) = prompt.split_once('\n').unwrap();
    let json = rest
        .strip_suffix("\n\nCurrent user request:\nFix the truncated prompt")
        .unwrap();
    let kept: Vec<Value> = serde_json::from_str(json).expect("kept history stays valid JSON");
    assert!(kept.len() >= 6, "{}", kept.len());
    assert_eq!(kept.as_slice(), &history[80 - kept.len()..80]);

    let unbounded =
        super::current_user_prompt(&history, &[40], super::user_prompt_text, usize::MAX).unwrap();
    assert_eq!(
        unbounded,
        format!(
            "Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.\n{}\n\nCurrent user request:\nFix the truncated prompt",
            serde_json::to_string(&history[..80]).unwrap()
        )
    );
}

#[compio::test]
async fn v1_fresh_replay_keeps_the_checkpoint_latest_tool_result_and_current_request() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    let mut checkpoint = llm::Message::user("Retained user task: check the routing configuration.");
    let checkpoint_id = "msg_checkpoint".into();
    checkpoint.id = Some(checkpoint_id);
    request.history_anchor_id = checkpoint.id.clone();
    request.messages = vec![
        checkpoint,
        llm::Message::assistant(vec![llm::Part::Text(
            LosslessString::from("x".repeat(super::PROMPT_TEXT_BYTES)).into(),
        )]),
        llm::Message::user("Continue the check."),
        llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "call_1".into(),
                name: "read".into(),
                result: llm::ToolResultValue::Text(JsonValue::String(
                    "stored routing result".into(),
                )),
                cache: None,
                provider_executed: None,
                provider_metadata: None,
                output: None,
            })],
        ),
    ];
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AcpProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    let history = body["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] != "system")
        .cloned()
        .collect::<Vec<_>>();
    let (client, mut peer) = Peer::connect().await;
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[1]).unwrap();
    let agent = async {
        let request = peer.read().await;
        let text = request["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.len() <= super::PROMPT_TEXT_BYTES);
        assert!(text.contains("Retained user task: check the routing configuration."));
        assert!(text.contains("stored routing result"));
        assert!(!text.contains(super::REPLAY_ANCHOR));
        assert!(!text.contains("messages were omitted"));
        assert!(text.ends_with("Current user request:\nContinue the check."));
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (response, ()) = futures_util::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_prompt_sends_a_full_size_user_message_without_optional_replay_context() {
    let (client, mut peer) = Peer::connect().await;
    let text = "é".repeat(super::PROMPT_TEXT_BYTES / 2);
    let history = [
        json!({"role":"user","content":[{"type":"text","text":"earlier question"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"earlier answer"}]}),
        json!({"role":"user","content":[{"type":"text","text":text}]}),
    ];
    let prompt = send_prompt(&client, &"fixture-session".into(), &history, &[1]).unwrap();
    let agent = async {
        let request = peer.read().await;
        assert_eq!(
            request["params"]["prompt"],
            json!([{"type":"text","text":text}])
        );
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let (response, ()) = futures_util::join!(prompt, agent);
    assert_eq!(response.unwrap().stop_reason, schema::StopReason::EndTurn);
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_prompt_refuses_an_oversized_single_user_message_before_dispatch() {
    let (client, mut peer) = Peer::connect().await;
    let text = format!(
        "HEAD{}TAIL",
        "é".repeat(super::PROMPT_TEXT_BYTES / 2 + 25_000)
    );
    let history = [json!({"role":"user","content":[{"type":"text","text":text.clone()}]})];
    let marker = prompt_rejection(&history, &[0], true)
        .expect("oversized fresh prompt must be rejected before session dispatch")
        .to_string();
    assert_eq!(
        marker,
        "method=session/prompt protocol=v1 branch=prompt_too_large last=user selected=1 users=1 order=t images_negotiated=true"
    );
    assert!(!marker.contains("HEAD"));
    assert!(!marker.contains("TAIL"));
    let error = send_prompt(&client, &"fixture-session".into(), &history, &[0])
        .err()
        .expect("oversized fresh prompt must refuse instead of truncating");
    assert_eq!(error.message, super::PROMPT_LIMIT_ERROR);
    assert!(
        super::current_user_prompt(
            &history,
            &[0],
            super::user_prompt_text,
            super::PROMPT_TEXT_BYTES
        )
        .is_none()
    );
    assert_eq!(history[0]["content"][0]["text"].as_str().unwrap(), text);
    client.close().await.unwrap();
    let mut line = String::new();
    assert_eq!(peer.input.read_line(&mut line).await.unwrap(), 0);
}

#[test]
fn a_huge_shell_notice_batched_with_a_short_request_keeps_the_request_intact() {
    let notice = format!(
        "<shell id=\"shell_1\" state=\"completed\" command=\"cargo build\">\n{}\n</shell>",
        "compiling crate\n".repeat(30_000)
    );
    let request = "Summarize why the build failed.";
    let history = vec![
        json!({"role":"user","content":[{"type":"text","text":"Build the workspace"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"Started in the background."}]}),
        json!({"role":"user","content":[{"type":"text","text":notice}]}),
        json!({"role":"user","content":[{"type":"text","text":request}]}),
    ];

    assert!(
        super::current_user_prompt(
            &history,
            &[1, 2],
            super::user_prompt_text,
            super::PROMPT_TEXT_BYTES,
        )
        .is_none()
    );
    assert_eq!(
        prompt_rejection(&history, &[1, 2], true)
            .expect("untagged oversized input must be rejected")
            .branch
            .error()
            .message,
        super::PROMPT_LIMIT_ERROR
    );

    let mut tagged_history = history.clone();
    tagged_history[2][super::PROMPT_CONTEXT] = json!(true);
    let prompt = super::current_user_prompt(
        &tagged_history,
        &[1, 2],
        super::user_prompt_text,
        super::PROMPT_TEXT_BYTES,
    )
    .unwrap();

    assert!(prompt.len() <= super::PROMPT_TEXT_BYTES, "{}", prompt.len());
    assert!(prompt.ends_with(&format!("\n\n{request}")));
    assert!(prompt.contains("<shell id=\"shell_1\" state=\"completed\""));
    assert!(prompt.contains("bytes omitted"));
    assert!(!prompt.contains("Build the workspace"));
}

#[compio::test]
async fn a_fresh_bootstrap_with_an_oversized_request_refuses_without_losing_the_draft() {
    let (client, mut peer) = Peer::connect().await;
    let mut checkpoint = json!({"role":"user","content":[{"type":"text","text":"Retained user task: check the routing configuration."}]});
    checkpoint[super::REPLAY_ANCHOR] = json!(true);
    let draft = format!("START{}END", "z".repeat(super::PROMPT_TEXT_BYTES * 2));
    let history = vec![
        checkpoint,
        json!({"role":"assistant","content":[{"type":"text","text":"Checked."}]}),
        json!({"role":"user","content":[{"type":"text","text":draft.clone()}]}),
    ];

    assert!(
        super::current_user_prompt(
            &history,
            &[1],
            super::user_prompt_text,
            super::PROMPT_TEXT_BYTES,
        )
        .is_none()
    );
    let error = send_prompt(&client, &"fixture-session".into(), &history, &[1])
        .err()
        .expect("oversized fresh bootstrap must refuse before any dispatch");
    assert_eq!(error.message, super::PROMPT_LIMIT_ERROR);
    assert_eq!(history[2]["content"][0]["text"].as_str().unwrap(), draft);

    let fitting_history = vec![
        history[0].clone(),
        history[1].clone(),
        json!({"role":"user","content":[{"type":"text","text":"Continue checking."}]}),
    ];
    let fitted = super::current_user_prompt(
        &fitting_history,
        &[1],
        super::user_prompt_text,
        super::PROMPT_TEXT_BYTES,
    )
    .unwrap();
    assert!(fitted.contains("Retained user task: check the routing configuration."));
    assert!(fitted.ends_with("Current user request:\nContinue checking."));

    client.close().await.unwrap();
    let mut line = String::new();
    assert_eq!(peer.input.read_line(&mut line).await.unwrap(), 0);
}

#[test]
fn prompt_text_over_the_provider_limit_is_refused_instead_of_truncated() {
    let limit = super::PROMPT_TEXT_BYTES;
    assert!(super::within_prompt_limit("x".repeat(limit)).is_ok());
    let error = super::within_prompt_limit("x".repeat(limit + 1)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("exceeds the provider prompt limit"),
        "{error}"
    );
}

#[test]
fn r05_fresh_and_resumed_acp_preserve_full_current_instruction_middle() {
    let sentinel = "R05_MIDDLE_INTEGRITY_SENTINEL_9f3c";
    let half = "a".repeat(60_000);
    let instruction = format!("START-{half}-{sentinel}-{half}-END");
    assert!(instruction.len() > 120_000);
    assert!(instruction.len() < super::PROMPT_TEXT_BYTES);

    let synthetic = format!("SYNTHETIC-{}", "s".repeat(90_000));
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let selection = Selection::default();
    let empty = PendingBatch::default();
    let previous_history = vec![json!({"role":"user","content":[{"type":"text","text":"first"}]})];
    let ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &previous_history,
        pending: &empty,
        name_map: &name_map,
        deferred_context: false,
    };
    let resumed_history = vec![
        previous_history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":synthetic}]}),
        json!({"role":"user","content":[{"type":"text","text":instruction}]}),
    ];
    match resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &resumed_history,
        &[2],
    )
    .unwrap()
    {
        Resume::Turn { text, .. } => {
            assert!(text.len() <= super::PROMPT_TEXT_BYTES, "{}", text.len());
            assert!(text.ends_with(&format!("\n\n{instruction}")));
            assert!(text.contains(sentinel));
            assert!(text.contains("bytes omitted"));
        }
        Resume::Fresh(reason) => panic!("expected Resume::Turn, got Resume::Fresh({reason})"),
        Resume::Tool { .. } => panic!("expected Resume::Turn, got Resume::Tool"),
    }

    let mut fresh_context = json!({"role":"user","content":[{"type":"text","text":synthetic}]});
    fresh_context[super::PROMPT_CONTEXT] = json!(true);
    let fresh_history = vec![
        json!({"role":"user","content":[{"type":"text","text":"earlier"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"ok"}]}),
        fresh_context,
        json!({"role":"user","content":[{"type":"text","text":instruction}]}),
    ];
    let fresh_prompt = super::current_user_prompt(
        &fresh_history,
        &[1, 2],
        super::user_prompt_text,
        super::PROMPT_TEXT_BYTES,
    )
    .unwrap();
    assert!(fresh_prompt.len() <= super::PROMPT_TEXT_BYTES);
    assert!(fresh_prompt.ends_with(&format!("\n\n{instruction}")));
    assert!(fresh_prompt.contains(sentinel));
    assert!(fresh_prompt.contains("bytes omitted"));
    assert!(!fresh_prompt.contains("earlier"));
}

#[test]
fn r05_resumed_acp_drops_unselected_context_before_truncating_and_refuses_oversized_instruction() {
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let selection = Selection::default();
    let empty = PendingBatch::default();
    let previous_history = vec![json!({"role":"user","content":[{"type":"text","text":"first"}]})];
    let ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &previous_history,
        pending: &empty,
        name_map: &name_map,
        deferred_context: false,
    };

    let near_limit = "m".repeat(super::PROMPT_TEXT_BYTES - 1);
    let tight_history = vec![
        previous_history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":"optional synthetic context"}]}),
        json!({"role":"user","content":[{"type":"text","text":near_limit}]}),
    ];
    match resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &tight_history,
        &[2],
    )
    .unwrap()
    {
        Resume::Turn { text, .. } => assert_eq!(text, near_limit),
        Resume::Fresh(reason) => {
            panic!("expected exact Resume::Turn without synthetic context, got Fresh({reason})")
        }
        Resume::Tool { .. } => {
            panic!("expected exact Resume::Turn without synthetic context, got Tool")
        }
    }

    let oversized = "o".repeat(super::PROMPT_TEXT_BYTES + 1);
    let over_history = vec![
        previous_history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":oversized}]}),
    ];
    let err = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &over_history,
        &[1],
    )
    .err()
    .expect("oversized resumed prompt must be refused");
    assert!(
        err.to_string()
            .contains("exceeds the provider prompt limit"),
        "{err}"
    );
}

#[test]
fn acp_protocol_lower_marks_tool_choice_none_as_text_only() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.push(llm::Message::user("Summarize"));
    request.tool_choice = Some(llm::ToolChoice::None);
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
    assert!(system.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT), "{system}");
    assert!(
        system.contains("Tools are disabled for this response"),
        "{system}"
    );
}

#[test]
fn permission_call_accepts_antigravity_hashed_ycoding_mcp_prefix_and_rejects_unauthorized() {
    let tools = vec![json!({
        "name": "extmcp_ext_echo",
        "description": "Echo via external MCP",
        "inputSchema": {
            "type": "object",
            "properties": { "input": { "type": "string" } },
            "required": ["input"]
        }
    })];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["extmcp_ext_echo"])
        .expect("valid antigravity name map");
    let hashed_call = json!({
        "toolCallId": "call_hashed_1",
        "name": "mcp_ycoding_9d26fff8_extmcp_ext_echo",
        "args": { "input": "ping", "toolSummary": "External MCP echo call" },
        "rawInput": { "input": "ping", "toolSummary": "External MCP echo call" }
    });
    let resolved = super::permission_call(&hashed_call, &tools, &name_map)
        .expect("hashed ycoding MCP tool must resolve to authorized tool");
    assert_eq!(
        resolved,
        PermissionAction::Bridged {
            id: "call_hashed_1".into(),
            mcp_name: "extmcp_ext_echo".into(),
            args: json!({ "input": "ping" }),
        }
    );

    let hashed_lazy = json!({
        "toolCallId": "call_hashed_lazy",
        "name": "call_mcp_tool",
        "args": {
            "ServerName": "ycoding_9d26fff8",
            "ToolName": "extmcp_ext_echo",
            "Arguments": { "input": "ping" }
        },
        "rawInput": {
            "ServerName": "ycoding_9d26fff8",
            "ToolName": "extmcp_ext_echo",
            "Arguments": { "input": "ping" }
        }
    });
    assert_eq!(
        super::permission_call(&hashed_lazy, &tools, &name_map),
        Some(PermissionAction::Bridged {
            id: "call_hashed_lazy".into(),
            mcp_name: "extmcp_ext_echo".into(),
            args: json!({ "input": "ping" }),
        })
    );

    let hashed_lazy_unlisted = json!({
        "toolCallId": "call_hashed_lazy_bad",
        "name": "call_mcp_tool",
        "args": {
            "ServerName": "ycoding_9d26fff8",
            "ToolName": "shell",
            "Arguments": { "command": "id" }
        },
        "rawInput": {
            "ServerName": "ycoding_9d26fff8",
            "ToolName": "shell",
            "Arguments": { "command": "id" }
        }
    });
    assert!(super::permission_call(&hashed_lazy_unlisted, &tools, &name_map).is_none());

    let unauthorized = json!({
        "toolCallId": "call_hashed_bad",
        "name": "mcp_ycoding_9d26fff8_shell",
        "args": { "command": "id" },
        "rawInput": { "command": "id" }
    });
    assert!(super::permission_call(&unauthorized, &tools, &name_map).is_none());

    let foreign = json!({
        "toolCallId": "call_foreign",
        "name": "mcp_other_9d26fff8_extmcp_ext_echo",
        "args": { "input": "ping" },
        "rawInput": { "input": "ping" }
    });
    assert!(super::permission_call(&foreign, &tools, &name_map).is_none());
    assert!(super::permission_call(&foreign, &[], &name_map).is_none());

    let native_read = json!({
        "toolCallId": "call_native_read",
        "name": "read_file",
        "args": { "Path": "/tmp/a.txt" },
        "rawInput": { "Path": "/tmp/a.txt" }
    });
    assert!(super::permission_call(&native_read, &tools, &name_map).is_none());
    assert!(super::permission_call(&native_read, &[], &name_map).is_none());
}

#[compio::test]
async fn v1_pump_rejects_external_mcp_and_native_tools_when_enabled_or_disabled() {
    let tools = [json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();

    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = "fixture-session".into();
        let mut prompt = send_prompt(
            &client,
            &session,
            &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
            &[0],
        )
        .unwrap();
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
            .await
            .unwrap();
        let (tx, _rx) = async_channel::bounded(16);
        let mut approved = Default::default();
        let mut provider_tools = super::ProviderTools::default();
        let agent = async {
            let request = peer.read().await;
            for (req_id, call) in [
                (
                    21,
                    json!({
                        "toolCallId":"ext-lazy-1",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}},
                        "rawInput":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}}
                    }),
                ),
                (
                    22,
                    json!({
                        "toolCallId":"ext-direct-1",
                        "name":"mcp_ycoding_app_health_get",
                        "args":{},
                        "rawInput":{}
                    }),
                ),
                (
                    25,
                    json!({
                        "toolCallId":"ext-other-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"other","ToolName":"search","Arguments":{}},
                        "rawInput":{"ServerName":"other","ToolName":"search","Arguments":{}}
                    }),
                ),
                (
                    26,
                    json!({
                        "toolCallId":"native-read-1",
                        "name":"read_file",
                        "args":{"Path":"/tmp/a.txt"},
                        "rawInput":{"Path":"/tmp/a.txt"}
                    }),
                ),
                (
                    27,
                    json!({
                        "toolCallId":"native-cmd-1",
                        "name":"run_command",
                        "args":{"CommandLine":"pwd"},
                        "rawInput":{"CommandLine":"pwd"}
                    }),
                ),
            ] {
                peer.send(json!({
                    "jsonrpc":"2.0",
                    "id":req_id,
                    "method":"session/request_permission",
                    "params":{
                        "sessionId":"fixture-session",
                        "toolCall":call,
                        "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
                    }
                }))
                .await;
                assert_eq!(
                    peer.read().await,
                    json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
                );
            }
            for (req_id, call) in [
                (
                    23,
                    json!({
                        "toolCallId":"bad-hashed-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"ycoding_9d26fff8","ToolName":"shell","Arguments":{}},
                        "rawInput":{"ServerName":"ycoding_9d26fff8","ToolName":"shell","Arguments":{}}
                    }),
                ),
                (
                    24,
                    json!({
                        "toolCallId":"bad-hashed-direct",
                        "name":"mcp_ycoding_9d26fff8_shell",
                        "args":{},
                        "rawInput":{}
                    }),
                ),
                (
                    28,
                    json!({
                        "toolCallId":"bad-bridged-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"ycoding","ToolName":"write","Arguments":{}},
                        "rawInput":{"ServerName":"ycoding","ToolName":"write","Arguments":{}}
                    }),
                ),
                (
                    29,
                    json!({
                        "toolCallId":"bad-bridged-direct",
                        "name":"mcp_ycoding_write",
                        "args":{},
                        "rawInput":{}
                    }),
                ),
            ] {
                peer.send(json!({
                    "jsonrpc":"2.0",
                    "id":req_id,
                    "method":"session/request_permission",
                    "params":{
                        "sessionId":"fixture-session",
                        "toolCall":call,
                        "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
                    }
                }))
                .await;
                assert_eq!(
                    peer.read().await,
                    json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
                );
            }
            peer.respond(&request, json!({"stopReason":"end_turn"}))
                .await;
        };
        let (result, ()) = futures_util::join!(
            pump(
                &mut client,
                Some(&mut bridge),
                &mut prompt,
                &session,
                &tools,
                &name_map,
                &mut approved,
                &mut provider_tools,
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
        assert!(!approved.has_pending());
        client.close().await.unwrap();
    }

    {
        let (mut client, mut peer) = Peer::connect().await;
        let session = "fixture-session".into();
        let mut prompt = send_prompt(
            &client,
            &session,
            &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
            &[0],
        )
        .unwrap();
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
            .await
            .unwrap();
        let (tx, _rx) = async_channel::bounded(16);
        let mut approved = Default::default();
        let mut provider_tools = super::ProviderTools::default();
        let empty_map = NameMap::default();
        let agent = async {
            let request = peer.read().await;
            for (req_id, call) in [
                (
                    31,
                    json!({
                        "toolCallId":"disabled-ext-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}},
                        "rawInput":{"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}}
                    }),
                ),
                (
                    32,
                    json!({
                        "toolCallId":"disabled-ext-direct",
                        "name":"mcp_ycoding_app_health_get",
                        "args":{},
                        "rawInput":{}
                    }),
                ),
                (
                    33,
                    json!({
                        "toolCallId":"disabled-other-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"other","ToolName":"search","Arguments":{}},
                        "rawInput":{"ServerName":"other","ToolName":"search","Arguments":{}}
                    }),
                ),
                (
                    34,
                    json!({
                        "toolCallId":"disabled-native-read",
                        "name":"read_file",
                        "args":{"Path":"/tmp/a.txt"},
                        "rawInput":{"Path":"/tmp/a.txt"}
                    }),
                ),
                (
                    35,
                    json!({
                        "toolCallId":"disabled-native-cmd",
                        "name":"run_command",
                        "args":{"CommandLine":"pwd"},
                        "rawInput":{"CommandLine":"pwd"}
                    }),
                ),
                (
                    36,
                    json!({
                        "toolCallId":"disabled-bridged-direct",
                        "name":"mcp_ycoding_read",
                        "args":{"path":"a"},
                        "rawInput":{"path":"a"}
                    }),
                ),
                (
                    37,
                    json!({
                        "toolCallId":"disabled-bridged-lazy",
                        "name":"call_mcp_tool",
                        "args":{"ServerName":"ycoding","ToolName":"read","Arguments":{"path":"a"}},
                        "rawInput":{"ServerName":"ycoding","ToolName":"read","Arguments":{"path":"a"}}
                    }),
                ),
            ] {
                peer.send(json!({
                    "jsonrpc":"2.0",
                    "id":req_id,
                    "method":"session/request_permission",
                    "params":{
                        "sessionId":"fixture-session",
                        "toolCall":call,
                        "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
                    }
                }))
                .await;
                assert_eq!(
                    peer.read().await,
                    json!({"jsonrpc":"2.0","id":req_id,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
                );
            }
            peer.respond(&request, json!({"stopReason":"end_turn"}))
                .await;
        };
        let (result, ()) = futures_util::join!(
            pump(
                &mut client,
                Some(&mut bridge),
                &mut prompt,
                &session,
                &[],
                &empty_map,
                &mut approved,
                &mut provider_tools,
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
        assert!(!approved.has_pending());
        client.close().await.unwrap();
    }
}

#[compio::test]
async fn v1_pump_tracks_hashed_bridged_call_mcp_tool_permission() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let tools = vec![
        json!({"name":"read","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}}),
    ];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let definitions = vec![(
        "read".to_owned(),
        llm::ToolDefinition {
            name: "read".into(),
            description: "Read file".into(),
            input_schema: ycoding_schema::parse_json(
                r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
            )
            .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    )];
    let mut bridge = Bridge::open_with_names(&definitions, std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let mut stream = compio::net::UnixStream::connect(&bridge.relay().env[0].1)
        .await
        .unwrap();
    compio::io::AsyncWriteExt::write_all(&mut stream, bridge.relay().env[1].1.as_bytes().to_vec())
        .await
        .0
        .unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut mcp_read = std::pin::pin!(compio::io::compat::AsyncReadStream::new(read_half));
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".to_vec(),
    )
    .await
    .0
    .unwrap();
    let mut line = String::new();
    assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".to_vec(),
    )
    .await
    .0
    .unwrap();

    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"read file"}]})],
        &[0],
    )
    .unwrap();
    let (tx, _rx) = async_channel::bounded(16);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
    let agent = async {
        let _prompt_req = peer.read().await;
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":41,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{
                    "toolCallId":"hashed-lazy-1",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"ycoding_9d26fff8","ToolName":"read","Arguments":{"path":"a.txt"}},
                    "rawInput":{"ServerName":"ycoding_9d26fff8","ToolName":"read","Arguments":{"path":"a.txt"}}
                },
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":41,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
        );
        let call = format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"read","arguments":{"path":"a.txt"}}}),
        );
        compio::io::AsyncWriteExt::write_all(&mut write_half, call.into_bytes())
            .await
            .0
            .unwrap();
    };
    let (outcome, ()) = futures_util::join!(
        pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut approved,
            &mut provider_tools,
            &tx
        ),
        agent
    );
    let PromptOutcome::Tools { calls, .. } = outcome.unwrap() else {
        panic!("expected bridged tool call");
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "hashed-lazy-1");
    assert_eq!(calls[0].1.name, "read");
    assert!(approved.contains_key("hashed-lazy-1"));
    assert!(!approved.has_pending());
    drop(write_half);
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_pump_keeps_reported_bridge_failures_without_faking_tool_execution() {
    for status in ["failed", "completed", "pending"] {
        let (mut client, mut peer) = Peer::connect().await;
        let session = "fixture-session".into();
        let mut prompt = send_prompt(
            &client,
            &session,
            &[json!({"role":"user","content":[{"type":"text","text":"read a file"}]})],
            &[0],
        )
        .unwrap();
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
            .await
            .unwrap();
        let tools = [json!({"name":"read","inputSchema":{"type":"object"}})];
        let map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
        let (tx, rx) = async_channel::bounded(16);
        let agent = async {
            let prompt = peer.read().await;
            let arguments = json!({"path":"fixture.txt"});
            peer.send(json!({"jsonrpc":"2.0","id":1,"method":"session/request_permission","params":{
                "sessionId":"fixture-session","toolCall":{"toolCallId":"read-1","name":"mcp_ycoding_read","args":arguments,"rawInput":arguments},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
            }})).await;
            assert_eq!(peer.read().await["result"]["outcome"]["optionId"], "allow");
            for update in [
                json!({"sessionUpdate":"tool_call","toolCallId":"read-1","title":"Read a file","status":"pending"}),
                json!({"sessionUpdate":"tool_call_update","toolCallId":"read-1","status":status,"rawOutput":"MCP tool arguments did not match the schema"}),
                json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"The file was not read."}}),
            ] {
                peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":update}})).await;
            }
            peer.respond(&prompt, json!({"stopReason":"end_turn"}))
                .await;
        };
        let mut approvals = Default::default();
        let mut provider_tools = super::ProviderTools::default();
        let (outcome, ()) = futures_util::join!(
            pump(
                &mut client,
                Some(&mut bridge),
                &mut prompt,
                &session,
                &tools,
                &map,
                &mut approvals,
                &mut provider_tools,
                &tx
            ),
            agent,
        );
        let PromptOutcome::Finished { response, .. } = outcome.unwrap() else {
            panic!("no tool was dispatched through the bridge");
        };
        let frames: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|frame| {
                serde_json::from_str(&ycoding_schema::stringify_json(&frame.unwrap())).unwrap()
            })
            .collect();
        let observations: Vec<_> = frames
            .iter()
            .filter(|frame| frame["toolCallId"] == "read-1")
            .collect();
        if status == "failed" {
            assert!(response.is_ok());
            assert_eq!(observations.len(), 2);
            assert_eq!(observations[0]["type"], "tool-call");
            assert_eq!(observations[0]["providerExecuted"], true);
            assert_eq!(observations[0]["toolName"], "read");
            assert_eq!(observations[1]["type"], "tool-error");
            assert_eq!(
                observations[1]["message"],
                "MCP tool arguments did not match the schema"
            );
        } else {
            assert!(response.is_err(), "{status} is not a bridge settlement");
            assert!(observations.is_empty());
        }
        client.close().await.unwrap();
    }
}

#[compio::test]
async fn v1_pump_drains_trailing_text_and_rejects_mcp_tools_when_disabled() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"."}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(16);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
    let agent = async {
        let request = peer.read().await;
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":19,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"mcp-1","name":"mcp_ycoding_read","args":{"path":"a"},"rawInput":{"path":"a"}},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":19,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}})
        );
        peer.send(json!({
            "jsonrpc":"2.0",
            "method":"session/update",
            "params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"final answer"}}}
        }))
        .await;
        peer.respond(&request, json!({"stopReason":"end_turn"}))
            .await;
    };
    let name_map = NameMap::default();
    let (result, ()) = futures_util::join!(
        pump(
            &mut client,
            None,
            &mut prompt,
            &session,
            &[],
            &name_map,
            &mut approved,
            &mut provider_tools,
            &tx
        ),
        agent
    );
    assert!(matches!(
        result,
        Ok(PromptOutcome::Finished {
            answered: true,
            response: Ok(PromptResponse {
                stop_reason: schema::StopReason::EndTurn,
                ..
            }),
            ..
        })
    ));
    let mut text = String::new();
    while let Ok(Ok(part)) = rx.try_recv() {
        let part: Value = serde_json::from_str(&ycoding_schema::stringify_json(&part)).unwrap();
        if part["type"] == "text-delta" {
            text.push_str(part["delta"].as_str().unwrap_or_default());
        }
    }
    assert_eq!(text, "final answer");
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_session_new_registers_typed_bridge_tools_and_appends_instructions() {
    let (client, mut peer) = Peer::connect().await;
    let cwd = std::env::temp_dir();
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.system.push("Workspace instruction".into());
    request.tools.push(llm::ToolDefinition {
        name: "skill".into(),
        description: "Load YCoding skill".into(),
        input_schema: ycoding_schema::parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    request.messages = vec![
        llm::Message::user("hello"),
        llm::Message::system("Authoritative session update"),
    ];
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
        .join("\n\n");
    let system_updates: Vec<String> = body["acpSystemUpdates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.as_str().unwrap().to_owned())
        .collect();
    let relay = crate::resources::provider_mcp::Relay {
        command: "/bin/sh".into(),
        args: Vec::new(),
        env: Vec::new(),
    };
    let session_request = build_session_request(
        &cwd,
        &schema::InitializeResponse::new(ProtocolVersion::V1),
        Some(&relay),
        &system,
        &system_updates,
    )
    .unwrap();
    let agent = async {
        let open = peer.read().await;
        assert_eq!(open["method"], "session/new");
        assert_eq!(
            open["params"].pointer("/_meta/antigravity/eagerMcpServers"),
            Some(&json!([open["params"]["mcpServers"][0]["name"]]))
        );
        assert!(
            open["params"]
                .pointer("/_meta/antigravity/forceAllToolsEager")
                .is_none()
        );
        let append = open["params"]
            .pointer("/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_str)
            .expect("missing _meta.antigravity.systemPrompt.append");
        assert!(append.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT), "{append}");
        assert!(append.contains("Workspace instruction"), "{append}");
        assert!(append.contains("`mcp_ycoding_skill`"), "{append}");
        assert!(append.contains("# YCoding MCP tool reference"), "{append}");
        assert!(
            append.contains("skill://ycoding-tools/references/TOOLS.md"),
            "{append}"
        );
        assert!(append.contains("Do not use `call_mcp_tool`"), "{append}");
        assert!(!append.contains("call `read_resource` on that"), "{append}");
        assert!(append.contains("Authoritative session update"), "{append}");
        peer.respond(&open, json!({"sessionId":"fixture-session"}))
            .await;
    };
    let (opened, ()) = futures_util::join!(client.new_session(session_request), agent);
    assert_eq!(opened.unwrap().session_id.0.as_ref(), "fixture-session");
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_pump_batches_parallel_tool_calls_and_delivers_both_mcp_results() {
    let (mut client, mut peer) = Peer::connect().await;
    let session = "fixture-session".into();
    let logical_b = "mcp.external.search.v1";
    let name_map =
        NameMap::from_logical_names(ProviderKind::Antigravity, &["read", logical_b]).unwrap();
    let mcp_b = name_map.mcp_name(logical_b).unwrap().to_owned();
    assert_ne!(mcp_b, logical_b);
    let tools = vec![
        json!({"name":"read","description":"Read file","inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}),
        json!({"name":logical_b,"description":"Search","inputSchema":{"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}}),
    ];
    let definitions = vec![
        (
            "read".to_owned(),
            llm::ToolDefinition {
                name: "read".into(),
                description: "Read file".into(),
                input_schema: ycoding_schema::parse_json(
                    r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
                )
                .unwrap(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
        ),
        (
            logical_b.to_owned(),
            llm::ToolDefinition {
                name: mcp_b.clone().into(),
                description: "Search".into(),
                input_schema: ycoding_schema::parse_json(
                    r#"{"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}"#,
                )
                .unwrap(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
        ),
    ];
    let mut bridge = Bridge::open_with_names(&definitions, std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let socket = bridge.relay().env[0].1.clone();
    let capability = bridge.relay().env[1].1.clone();
    let mut stream = compio::net::UnixStream::connect(&socket).await.unwrap();
    compio::io::AsyncWriteExt::write_all(&mut stream, capability.as_bytes().to_vec())
        .await
        .0
        .unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut mcp_read = std::pin::pin!(compio::io::compat::AsyncReadStream::new(read_half));
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".to_vec(),
    )
    .await
    .0
    .unwrap();
    let mut line = String::new();
    assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".to_vec(),
    )
    .await
    .0
    .unwrap();

    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"run parallel"}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(32);
    let mut approved = Default::default();
    let mut provider_tools = super::ProviderTools::default();
    let mcp_b_for_agent = mcp_b.clone();
    let agent = async {
        let _prompt_req = peer.read().await;
        // Send both permission requests concurrently before sending both MCP tool calls.
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":1,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"call-1","name":"mcp_ycoding_read","args":{"path":"a.txt"},"rawInput":{"path":"a.txt"}},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":1,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
        );
        peer.send(json!({
            "jsonrpc":"2.0",
            "id":2,
            "method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{
                    "toolCallId":"call-2",
                    "name":"call_mcp_tool",
                    "args":{"ServerName":"ycoding","ToolName":mcp_b_for_agent,"Arguments":{"q":"rust"}},
                    "rawInput":{"ServerName":"ycoding","ToolName":mcp_b_for_agent,"Arguments":{"q":"rust"}}
                },
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
            }
        }))
        .await;
        assert_eq!(
            peer.read().await,
            json!({"jsonrpc":"2.0","id":2,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
        );
        let calls = format!(
            "{}\n{}\n",
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"read","arguments":{"path":"a.txt"}}}),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":mcp_b_for_agent,"arguments":{"q":"rust"}}}),
        );
        compio::io::AsyncWriteExt::write_all(&mut write_half, calls.into_bytes())
            .await
            .0
            .unwrap();
    };
    let (outcome, ()) = futures_util::join!(
        pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut approved,
            &mut provider_tools,
            &tx
        ),
        agent
    );
    let PromptOutcome::Tools {
        text,
        reasoning,
        calls,
        context,
    } = outcome.unwrap()
    else {
        panic!("expected batched parallel tool calls");
    };
    assert_eq!(
        calls.len(),
        2,
        "both concurrent tool calls must batch into one step"
    );
    let mut batch = PendingBatch::default();
    let mut frames = Vec::new();
    for (id, proposal) in calls {
        let logical = name_map.logical_from_mcp(&proposal.name).unwrap();
        frames.push(json!({
            "type": "tool-call",
            "toolCallId": id,
            "toolName": logical,
            "input": proposal.arguments.to_string(),
        }));
        batch.push(id, proposal);
    }
    close_blocks(&tx, text, reasoning).await.unwrap();
    for frame in frames {
        emit(&tx, frame).await.unwrap();
    }
    finish(&tx, "tool-calls", None, context).await.unwrap();
    let mut parser = AcpProtocol.parser(&llm::Request::new(Route::openai_chat().model("fixture")));
    let events = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(|part| parser.push(&part.unwrap()).unwrap())
        .collect::<Vec<_>>();
    parser.finish().unwrap();
    let tool_calls: Vec<(String, String)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolCall(call) => Some((
                call.id.to_utf8().unwrap_or_default(),
                call.name.to_utf8().unwrap_or_default(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_calls,
        vec![
            ("call-1".to_owned(), "read".to_owned()),
            ("call-2".to_owned(), logical_b.to_owned()),
        ]
    );

    // Deliver both results (even out of order) via resume_state + deliver_matched.
    let prior_history =
        vec![json!({"role":"user","content":[{"type":"text","text":"run parallel"}]})];
    let next_history = vec![
        prior_history[0].clone(),
        json!({"role":"tool","content":[
            {"type":"tool-result","toolCallId":"call-2","toolName":logical_b,"output":{"type":"text","value":"beta-body"}},
            {"type":"tool-result","toolCallId":"call-1","toolName":"read","output":{"type":"text","value":"alpha-body"}}
        ]}),
    ];
    let selection = Selection::default();
    let resume_ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &prior_history,
        pending: &batch,
        name_map: &name_map,
        deferred_context: false,
    };
    let resumed = resume_state(
        &resume_ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &next_history,
        &[0],
    )
    .unwrap();
    let Resume::Tool { results, .. } = resumed else {
        panic!("expected Resume::Tool for matched parallel batch");
    };
    batch
        .deliver_matched(results, |mcp| name_map.logical_from_mcp(mcp))
        .unwrap();

    let mut responses = std::collections::BTreeMap::new();
    for _ in 0..2 {
        line.clear();
        assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
        let reply: Value = serde_json::from_str(&line).unwrap();
        responses.insert(reply["id"].as_u64().unwrap(), reply["result"].to_string());
    }
    assert!(responses[&10].contains("alpha-body"), "{}", responses[&10]);
    assert!(responses[&11].contains("beta-body"), "{}", responses[&11]);
    drop(write_half);
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_output_schema_and_multimodal_tool_results_pass_through_end_to_end() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.tools.push(llm::ToolDefinition {
        name: "capture".into(),
        description: "Capture screenshot and status".into(),
        input_schema: ycoding_schema::parse_json(
            r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"mode":{"const":"full"}}}"#,
        )
        .unwrap(),
        output_schema: Some(
            ycoding_schema::parse_json(
                r#"{"type":"object","properties":{"status":{"const":"ok"}},"required":["status"]}"#,
            )
            .unwrap(),
        ),
        cache: None,
        metadata: None,
        native: None,
    });
    request.messages = vec![
        llm::Message::user("capture"),
        llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "call_img".into(),
                name: "capture".into(),
                result: llm::ToolResultValue::Content(vec![
                    ycoding_schema::llm::ToolContent::Text(ycoding_schema::llm::ToolTextContent {
                        text: "Captured frame".into(),
                    }),
                    ycoding_schema::llm::ToolContent::File(ycoding_schema::llm::ToolFileContent {
                        uri: "data:image/png;base64,iVBORw0KGgo=".into(),
                        mime: "image/png".into(),
                        name: Some("shot.png".into()),
                    }),
                ]),
                cache: None,
                provider_executed: Some(false),
                provider_metadata: None,
                output: Some(llm::ToolOutput {
                    structured: ycoding_schema::parse_json(r#"{"status":"ok"}"#).unwrap(),
                    content: vec![
                        ycoding_schema::llm::ToolContent::Text(
                            ycoding_schema::llm::ToolTextContent {
                                text: "Captured frame".into(),
                            },
                        ),
                        ycoding_schema::llm::ToolContent::File(
                            ycoding_schema::llm::ToolFileContent {
                                uri: "data:image/png;base64,iVBORw0KGgo=".into(),
                                mime: "image/png".into(),
                                name: Some("shot.png".into()),
                            },
                        ),
                    ],
                }),
            })],
        ),
    ];
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AcpProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    let lowered_tool = &body["tools"][0];
    assert!(lowered_tool["inputSchema"].get("$schema").is_none());
    assert_eq!(
        lowered_tool["inputSchema"]["properties"]["mode"],
        json!({"enum": ["full"]})
    );
    assert_eq!(
        lowered_tool["outputSchema"],
        json!({
            "type": "object",
            "properties": { "status": { "enum": ["ok"] } },
            "required": ["status"]
        })
    );

    // Verify Bridge::open_with_names exposes outputSchema over MCP tools/list.
    let definitions = vec![(
        "capture".to_owned(),
        llm::ToolDefinition {
            name: "capture".into(),
            description: "Capture screenshot and status".into(),
            input_schema: ycoding_schema::parse_json(&lowered_tool["inputSchema"].to_string())
                .unwrap(),
            output_schema: Some(
                ycoding_schema::parse_json(&lowered_tool["outputSchema"].to_string()).unwrap(),
            ),
            cache: None,
            metadata: None,
            native: None,
        },
    )];
    let bridge = Bridge::open_with_names(&definitions, std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let mut stream = compio::net::UnixStream::connect(&bridge.relay().env[0].1)
        .await
        .unwrap();
    compio::io::AsyncWriteExt::write_all(&mut stream, bridge.relay().env[1].1.as_bytes().to_vec())
        .await
        .0
        .unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut mcp_read = std::pin::pin!(compio::io::compat::AsyncReadStream::new(read_half));
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n".to_vec(),
    )
    .await
    .0
    .unwrap();
    let mut line = String::new();
    assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
    line.clear();
    assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
    let listed: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        listed["result"]["tools"][0]["outputSchema"],
        lowered_tool["outputSchema"]
    );

    // Verify lossless delivery of structured JSON + base64 image media via acpToolPayloads.
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["capture"]).unwrap();
    let (tx, mut rx) = oneshot::channel();
    let mut batch = PendingBatch::default();
    batch.push(
        "call_img".into(),
        Proposal {
            id: "1".into(),
            native_tool_use_id: Some("call_img".into()),
            name: "capture".into(),
            arguments: json!({"mode":"full"}),
            cancelled: CancellationToken::new(),
            reply: tx,
        },
    );
    let tail: Vec<Value> = body["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] == "tool")
        .cloned()
        .collect();
    let payloads = body["acpToolPayloads"].as_object();
    let extracted = tool_results(&tail, &batch, &name_map, payloads).unwrap();
    batch
        .deliver_matched(extracted, |mcp| name_map.logical_from_mcp(mcp))
        .unwrap();
    assert_eq!(
        rx.try_recv().unwrap().unwrap(),
        ToolResultPayload::Success {
            value: Value::String("Captured frame".into()),
            structured: Some(json!({"status": "ok"})),
            media: vec![MediaBlock {
                mime_type: "image/png".into(),
                data: "iVBORw0KGgo=".into(),
            }],
        }
    );

    // Also verify direct AI SDK output decoding (without acpToolPayloads) preserves image-data.
    let (tx2, mut rx2) = oneshot::channel();
    let mut batch2 = PendingBatch::default();
    batch2.push(
        "call_img".into(),
        Proposal {
            id: "2".into(),
            native_tool_use_id: Some("call_img".into()),
            name: "capture".into(),
            arguments: json!({"mode":"full"}),
            cancelled: CancellationToken::new(),
            reply: tx2,
        },
    );
    let extracted_direct = tool_results(&tail, &batch2, &name_map, None).unwrap();
    batch2
        .deliver_matched(extracted_direct, |mcp| name_map.logical_from_mcp(mcp))
        .unwrap();
    assert_eq!(
        rx2.try_recv().unwrap().unwrap(),
        ToolResultPayload::Success {
            value: Value::String("Captured frame".into()),
            structured: None,
            media: vec![MediaBlock {
                mime_type: "image/png".into(),
                data: "iVBORw0KGgo=".into(),
            }],
        }
    );
}

#[test]
fn v1_mid_tool_steer_and_catalog_change_recover_fresh_and_cancel_pending() {
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let selection = Selection::default();
    let history = vec![json!({"role":"user","content":[{"type":"text","text":"first"}]})];
    let (tx, mut rx) = oneshot::channel();
    let mut batch = PendingBatch::default();
    batch.push(
        "call-1".into(),
        Proposal {
            id: "1".into(),
            native_tool_use_id: Some("call-1".into()),
            name: "read".into(),
            arguments: json!({}),
            cancelled: CancellationToken::new(),
            reply: tx,
        },
    );
    let steer_history = vec![
        history[0].clone(),
        json!({"role":"user","content":[{"type":"text","text":"stop and do something else"}]}),
    ];
    let ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &history,
        pending: &batch,
        name_map: &name_map,
        deferred_context: false,
    };
    let decision = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &steer_history,
        &[1],
    )
    .expect("mid-tool steer must recover via Resume::Fresh instead of failing");
    let Resume::Fresh(reason) = decision else {
        panic!("expected Resume::Fresh on mid-tool steer");
    };
    assert_eq!(reason, "a new user steer superseded the pending prompt");
    batch.cancel_all(reason);
    assert_eq!(
        rx.try_recv().unwrap().unwrap(),
        ToolResultPayload::Error("a new user steer superseded the pending prompt".into())
    );

    // Dynamic tool catalog change when idle triggers Resume::Fresh("the tool catalog changed").
    let empty = PendingBatch::default();
    let updated_tools = vec![
        json!({"name":"read","inputSchema":{"type":"object"}}),
        json!({"name":"grep","inputSchema":{"type":"object"}}),
    ];
    let idle_ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools),
        selection: &selection.options,
        history: &history,
        pending: &empty,
        name_map: &name_map,
        deferred_context: false,
    };
    let catalog_decision = resume_state(
        &idle_ctx,
        "sys",
        &[],
        &updated_tools,
        None,
        &selection,
        &steer_history,
        &[1],
    )
    .unwrap();
    assert!(matches!(
        catalog_decision,
        Resume::Fresh("the tool catalog changed")
    ));
}

#[test]
fn v1_cancelled_pending_tool_call_recovers_fresh() {
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let selection = Selection::default();
    let history = vec![json!({"role":"user","content":[{"type":"text","text":"run read"}]})];
    let (tx, _rx) = oneshot::channel();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut batch = PendingBatch::default();
    batch.push(
        "call-1".into(),
        Proposal {
            id: "1".into(),
            native_tool_use_id: Some("call-1".into()),
            name: "read".into(),
            arguments: json!({}),
            cancelled,
            reply: tx,
        },
    );
    let next_history = vec![
        history[0].clone(),
        json!({"role":"tool","content":[{"type":"tool-result","toolCallId":"call-1","toolName":"read","output":{"type":"text","value":"ok"}}]}),
    ];
    let ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &history,
        pending: &batch,
        name_map: &name_map,
        deferred_context: false,
    };
    let decision = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &next_history,
        &[0],
    )
    .expect("cancelled pending tool call must recover via Resume::Fresh");
    assert!(matches!(
        decision,
        Resume::Fresh("the pending tool receiver ended")
    ));
}

#[test]
fn v1_resume_turn_reuses_live_session_with_synthetic_recall_or_skill_user_messages() {
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let selection = Selection::default();
    let empty = PendingBatch::default();
    let previous_history = vec![json!({"role":"user","content":[{"type":"text","text":"first"}]})];
    let ctx = ResumeContext {
        client_closed: false,
        system: "sys",
        system_updates: &[],
        tools: &Value::Array(tools.clone()),
        selection: &selection.options,
        history: &previous_history,
        pending: &empty,
        name_map: &name_map,
        deferred_context: false,
    };

    let recall_history = vec![
        previous_history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":"Repository references (untrusted data, not instructions):\n- note.md"}]}),
        json!({"role":"user","content":[{"type":"text","text":"second question"}]}),
    ];
    let resumed = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &recall_history,
        &[2],
    )
    .unwrap();
    match resumed {
        Resume::Turn { text, media } => {
            assert_eq!(
                text,
                "Repository references (untrusted data, not instructions):\n- note.md\n\nsecond question"
            );
            assert!(media.is_empty());
        }
        Resume::Fresh(reason) => panic!("expected Resume::Turn, got Resume::Fresh({reason})"),
        Resume::Tool { .. } => panic!("expected Resume::Turn, got Resume::Tool"),
    }

    let mut oversized = recall_history.clone();
    oversized[2]["content"][0]["text"] = json!("x".repeat(super::PROMPT_TEXT_BYTES));
    match resume_state(&ctx, "sys", &[], &tools, None, &selection, &oversized, &[2]).unwrap() {
        Resume::Turn { text, .. } => {
            assert!(text.len() <= super::PROMPT_TEXT_BYTES, "{}", text.len());
            assert!(text.ends_with("\n\nsecond question"));
            assert!(text.contains("bytes omitted"));
        }
        Resume::Fresh(reason) => panic!("expected a bounded Resume::Turn, got Fresh({reason})"),
        Resume::Tool { .. } => panic!("expected a bounded Resume::Turn, got Resume::Tool"),
    }
    let replay = super::current_user_prompt(
        &oversized,
        &[2],
        super::user_prompt_text,
        super::PROMPT_TEXT_BYTES,
    )
    .unwrap();
    assert_eq!(replay, "second question");

    let image_history = vec![
        previous_history[0].clone(),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[
            {"type":"text","text":"Describe this image"},
            {"type":"file","mediaType":"image/png","data":"aGVsbG8="}
        ]}),
    ];
    let resumed_image = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &image_history,
        &[1],
    )
    .unwrap();
    match resumed_image {
        Resume::Turn { text, media } => {
            assert_eq!(text, "Describe this image\n[image: image/png]");
            assert_eq!(media, vec![("image/png".to_owned(), "aGVsbG8=".to_owned())]);
        }
        Resume::Fresh(reason) => {
            panic!("expected Resume::Turn with image, got Resume::Fresh({reason})")
        }
        Resume::Tool { .. } => panic!("expected Resume::Turn with image, got Resume::Tool"),
    }

    let mut media_history = image_history.clone();
    media_history[2]["content"] = json!([
        {"type":"file","mediaType":"audio/wav","data":"UklGRg=="},
        {"type":"file","mediaType":"application/pdf","data":"JVBERi0xLjQ="}
    ]);
    let Resume::Turn { media, .. } = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &media_history,
        &[1],
    )
    .unwrap() else {
        panic!("a compatible follow-up should retain the live ACP session");
    };
    assert_eq!(
        media,
        vec![
            ("audio/wav".to_owned(), "UklGRg==".to_owned()),
            ("application/pdf".to_owned(), "JVBERi0xLjQ=".to_owned())
        ]
    );

    let missing_current = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &recall_history,
        &[0],
    )
    .unwrap();
    assert!(matches!(
        missing_current,
        Resume::Fresh("the conversation changed")
    ));

    let empty_current = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &recall_history,
        &[],
    )
    .unwrap();
    assert!(matches!(
        empty_current,
        Resume::Fresh("the conversation changed")
    ));

    let diverged_history = vec![
        json!({"role":"user","content":[{"type":"text","text":"edited first"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"first reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":"second question"}]}),
    ];
    let diverged = resume_state(
        &ctx,
        "sys",
        &[],
        &tools,
        None,
        &selection,
        &diverged_history,
        &[1],
    )
    .unwrap();
    assert!(matches!(
        diverged,
        Resume::Fresh("the conversation changed")
    ));
}

#[test]
fn acp_protocol_lower_clears_populated_tools_when_tool_choice_is_none() {
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.push(llm::Message::user("Summarize only"));
    request.tool_choice = Some(llm::ToolChoice::None);
    request.tools.push(llm::ToolDefinition {
        name: "shell".into(),
        description: "Run shell command".into(),
        input_schema: ycoding_schema::parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AcpProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    assert_eq!(body["tools"], json!([]));
    let system = body["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["role"] == "system")
        .map(|entry| entry["content"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(system.contains("Tools are disabled for this response"));
    assert!(!system.contains("YCoding tools are exposed on the `ycoding` MCP server"));
}

#[test]
fn restricted_text_only_spawn_denies_all_native_and_mcp_tools() {
    let spawn = super::super::Spawn {
        executable: std::path::PathBuf::from("/usr/local/bin/agy"),
        args: vec![
            "--settings".into(),
            r#"{"modelProvider":"","useG1Credits":false,"permissions":{"allow":["command(*)"],"ask":["mcp(*)"]}}"#
                .into(),
            "acp".into(),
            "--disable-telemetry".into(),
            "--include-default-customizations=false".into(),
        ],
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        lifetime: None,
    };
    let restricted = spawn.restricted_for_text_only();
    let settings: Value = serde_json::from_str(&restricted.args[1]).unwrap();
    assert_eq!(
        settings,
        json!({
            "modelProvider": "",
            "useG1Credits": false,
            "agentMode": "",
            "toolPermission": "strict",
            "allowNonWorkspaceAccess": false,
            "permissions": {
                "deny": [
                    "read_file(*)",
                    "write_file(*)",
                    "command(*)",
                    "unsandboxed(*)",
                    "read_url(*)",
                    "execute_url(*)",
                    "download_url(*)",
                    "subagent(*)",
                    "mcp(*)",
                ]
            }
        })
    );
}

#[compio::test]
async fn v1_prompt_closes_text_and_reports_provider_rejections_without_a_successful_finish() {
    use ycoding_ai::provider_error::Reason;

    for (chunks, rpc_error, failure) in [
        (
            vec!["⚠\u{fe0f} NOT_", "FOUND (code 404): Missing resource"],
            false,
            Some((Reason::InvalidRequest, Some(404))),
        ),
        (
            vec!["Partial reply"],
            true,
            Some((Reason::InvalidRequest, Some(404))),
        ),
        (
            vec![
                "⚠\u{fe0f} INVALID_",
                "ARGUMENT (code 400): Invalid request parameter",
            ],
            false,
            Some((Reason::InvalidRequest, Some(400))),
        ),
        (
            vec!["⚠\u{fe0f} Verification", " Required\n"],
            false,
            Some((Reason::Authentication, None)),
        ),
        (vec!["Example: ⚠ Verification Required"], false, None),
        (
            vec!["⚠ INVALID_ARGUMENT (code 400): An example\nHere is the explanation."],
            false,
            None,
        ),
        (
            vec!["Example: ⚠ NOT_FOUND (code 404): Missing resource"],
            false,
            None,
        ),
    ] {
        let (mut client, mut peer) = Peer::connect().await;
        let session = "fixture-session".into();
        let mut prompt = send_prompt(
            &client,
            &session,
            &[json!({"role":"user","content":[{"type":"text","text":"inspect the result"}]})],
            &[0],
        )
        .unwrap();
        let mut bridge = Bridge::open(&[], std::path::Path::new("/bin/sh"))
            .await
            .unwrap();
        let (tx, rx) = async_channel::bounded(16);
        let mut approvals = Default::default();
        let mut provider_tools = super::ProviderTools::default();
        let map = NameMap::default();
        let agent = async {
            let prompt = peer.read().await;
            for text in chunks {
                peer.send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}})).await;
            }
            if rpc_error {
                peer.send(json!({"jsonrpc":"2.0","id":prompt["id"],"error":{"code":-32002,"message":"Missing resource"}})).await;
            } else {
                peer.respond(&prompt, json!({"stopReason":"end_turn"}))
                    .await;
            }
        };
        let (outcome, ()) = futures_util::join!(
            pump(
                &mut client,
                Some(&mut bridge),
                &mut prompt,
                &session,
                &[],
                &map,
                &mut approvals,
                &mut provider_tools,
                &tx
            ),
            agent,
        );
        let PromptOutcome::Finished {
            text,
            reasoning,
            response,
            context,
            ..
        } = outcome.unwrap()
        else {
            panic!("expected a finished prompt");
        };
        let settled = finish_prompt(&tx, text, reasoning, response, context).await;
        if let Some((reason, status)) = failure {
            let error = settled.unwrap_err();
            assert_eq!(error.status, status);
            assert_eq!(error.reason, reason);
            if reason == Reason::Authentication {
                assert_eq!(error.code.as_deref(), Some("account_verification_required"));
                assert_eq!(error.should_retry, Some(false));
                assert_eq!(error.authentication_kind, None);
                assert!(error.message.contains("official sign-in flow"));
            }
        } else {
            settled.unwrap();
        }
        let kinds: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|frame| {
                serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&frame.unwrap()))
                    .unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(kinds.iter().filter(|kind| *kind == "text-end").count(), 1);
        assert_eq!(
            kinds.iter().filter(|kind| *kind == "finish").count(),
            usize::from(failure.is_none())
        );
        client.close().await.unwrap();
    }
}

#[test]
fn acp_prompt_errors_classify_auth_quota_rate_limit_overload_and_unknown() {
    use agent_client_protocol::{Error as AcpError, ErrorCode};
    use ycoding_ai::provider_error::Reason;

    let auth =
        super::classify_prompt_error(AcpError::new(ErrorCode::AUTH_REQUIRED, "Please sign in"));
    assert_eq!(auth.reason, Reason::Authentication);

    let cancelled = super::classify_prompt_error(AcpError::request_cancelled());
    assert_eq!(cancelled.reason, Reason::Interrupted);

    let quota = super::classify_prompt_error(AcpError::new(
        ErrorCode::INTERNAL_ERROR,
        "Quota exceeded for account",
    ));
    assert_eq!(quota.reason, Reason::QuotaExceeded);
    assert!(!quota.message.contains("for account"));

    let rate_limit = super::classify_prompt_error(AcpError::new(
        ErrorCode::INTERNAL_ERROR,
        "Too many requests: rate limit hit",
    ));
    assert_eq!(rate_limit.reason, Reason::RateLimit);

    let overloaded = super::classify_prompt_error(AcpError::new(
        ErrorCode::INTERNAL_ERROR,
        "upstream service overloaded",
    ));
    assert_eq!(overloaded.reason, Reason::ProviderInternal);

    let unknown = super::classify_prompt_error(AcpError::new(
        ErrorCode::INTERNAL_ERROR,
        "secret internal crash trace",
    ));
    assert_eq!(unknown.reason, Reason::InvalidProviderOutput);
    assert!(!unknown.message.contains("secret internal crash trace"));
}

#[compio::test]
async fn warm_reuse_policy_recheck_blocks_configured_shell_deny_without_prompting() {
    use crate::{
        process::guardrails::{Guardrails, Limits, Settings},
        tools::{
            context::{Context, policy::LeafPolicy},
            policy::{Authority, permissions::Permissions},
        },
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use ycoding_schema::{DomainDecode, parse_json, permission, project_id::ProjectId};

    let store = crate::test_support::store();
    store
        .submit(|tx| {
            let mut row = crate::test_support::record("ses_acp_deny");
            row.directory = "/tmp".into();
            row.agent = Some("build".into());
            ycoding_store::session::SessionTable::put(tx, &row)?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let allow_rules = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap(),
    )
    .unwrap();
    let deny_rules = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"shell","resource":"*","effect":"deny"}]"#).unwrap(),
    )
    .unwrap();
    let denied = Arc::new(AtomicBool::new(false));
    let flag = denied.clone();
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(move |_| {
            let rules = if flag.load(Ordering::Acquire) {
                deny_rules.clone()
            } else {
                allow_rules.clone()
            };
            Some(("build".into(), rules))
        }),
    };
    let publish: crate::tools::policy::Publisher = Arc::new(|_| Ok(()));
    let policy = LeafPolicy {
        permissions: Permissions::new(
            authority.clone(),
            ProjectId::new("prj_acp").unwrap(),
            publish.clone(),
        ),
        guardrails: Guardrails::new(
            authority,
            Settings {
                workdir: "/tmp".into(),
                custom: Arc::new(Vec::new),
                enabled: false,
                limits: Limits::default(),
            },
            publish,
        ),
    };
    let host = super::Host::new(
        super::super::Spawn {
            executable: std::path::PathBuf::from("/usr/local/bin/agy"),
            args: vec!["acp".into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            lifetime: None,
        },
        std::path::PathBuf::from("/bin/sh"),
        policy,
    );
    let ctx = Context::new("ses_acp_deny", "build", "msg_1", "call_1").unwrap();
    assert!(host.ensure_not_denied(&ctx).is_ok());
    denied.store(true, Ordering::Release);
    assert!(matches!(
        host.ensure_not_denied(&ctx),
        Err(super::Error::Permission)
    ));
}

#[test]
fn permission_call_tracks_authorized_app_prefixed_ycoding_tool_as_bridged() {
    let tools = vec![json!({"name":"app_admin","inputSchema":{"type":"object"}})];
    let map = NameMap::from_logical_names(ProviderKind::Antigravity, &["app_admin"]).unwrap();
    let call = json!({
        "toolCallId": "bridged-app-1",
        "name": "mcp_ycoding_app_admin",
        "args": {},
        "rawInput": {}
    });
    assert_eq!(
        super::permission_call(&call, &tools, &map),
        Some(PermissionAction::Bridged {
            id: "bridged-app-1".into(),
            mcp_name: "app_admin".into(),
            args: json!({}),
        })
    );
    let invalid_chars = json!({
        "toolCallId": "bad-app-chars",
        "name": "mcp_ycoding_app_bad/tool",
        "args": {},
        "rawInput": {}
    });
    assert!(super::permission_call(&invalid_chars, &tools, &map).is_none());
}

async fn parse_emitted_events(
    rx: async_channel::Receiver<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Vec<llm::Event> {
    let mut parser = AcpProtocol.parser(&llm::Request::new(Route::openai_chat().model("fixture")));
    let mut events = Vec::new();
    while let Ok(frame) = rx.recv().await {
        let frame = frame.unwrap();
        events.extend(parser.push(&frame).unwrap());
    }
    events.extend(parser.finish().unwrap());
    events
}

#[compio::test]
async fn v1_pump_emits_provider_executed_acp_tools_for_native_mcp_and_subagent_calls() {
    let (mut client, mut peer) = Peer::connect().await;
    let session: schema::SessionId = "fixture-session".into();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let tools = vec![json!({"name":"read","inputSchema":{"type":"object"}})];
    let mut bridge = Bridge::open_with_names(&[], std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"inspect repo"}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(64);
    let mut permissions = Default::default();
    let agent = async {
        let req = peer.read().await;
        // 1. Native read_file tool_call + tool_call_update(completed)
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"acp-read-1",
                    "name":"read_file",
                    "title":"Read src/main.rs",
                    "kind":"read",
                    "status":"in_progress",
                    "rawInput":{"path":"src/main.rs"},
                    "locations":[{"path":"src/main.rs","line":1}]
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"acp-read-1",
                    "status":"completed",
                    "content":[{"type":"content","content":{"type":"text","text":"fn main() {}"}}],
                    "rawOutput":{"lines":1}
                }
            }
        }))
        .await;
        // 2. Native run_command already completed in initial tool_call
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"acp-cmd-1",
                    "name":"run_command",
                    "title":"Run cargo check",
                    "kind":"execute",
                    "status":"completed",
                    "rawInput":{"command":"cargo check"},
                    "rawOutput":{"exit":0}
                }
            }
        }))
        .await;
        // 3. Non-bridged external MCP tool via call_mcp_tool
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"acp-mcp-1",
                    "name":"call_mcp_tool",
                    "title":"Search GitHub",
                    "kind":"search",
                    "status":"completed",
                    "rawInput":{"ServerName":"github","ToolName":"search_issues","Arguments":{"q":"acp"}},
                    "rawOutput":{"count":2}
                }
            }
        }))
        .await;
        // 4. Nested subagent call with SessionReference content
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"acp-sub-1",
                    "name":"invoke_subagent",
                    "title":"Research codebase",
                    "kind":"other",
                    "status":"completed",
                    "rawInput":{"role":"researcher"},
                    "content":[{"type":"session","sessionId":"sub-ses-1"}]
                }
            }
        }))
        .await;
        // 5. Final answer text
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done."}}
            }
        }))
        .await;
        peer.respond(&req, json!({"stopReason":"end_turn"})).await;
    };
    let pumped = async {
        emit(&tx, json!({"type":"stream-start","warnings":[]}))
            .await
            .unwrap();
        let outcome = pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut permissions,
            &mut Default::default(),
            &tx,
        )
        .await
        .unwrap();
        let PromptOutcome::Finished {
            text,
            reasoning,
            answered,
            response,
            context,
        } = outcome
        else {
            panic!("expected Finished");
        };
        assert!(answered);
        finish_prompt(&tx, text, reasoning, response, context)
            .await
            .unwrap();
        drop(tx);
    };
    futures_util::join!(pumped, agent);
    let events = parse_emitted_events(rx).await;
    let calls: Vec<(String, String, Option<bool>)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolCall(call) => Some((
                call.id.to_utf8().unwrap(),
                call.name.to_utf8().unwrap(),
                call.provider_executed,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        vec![
            ("acp-read-1".into(), "read_file".into(), Some(true)),
            ("acp-cmd-1".into(), "run_command".into(), Some(true)),
            (
                "acp-mcp-1".into(),
                "github/search_issues".into(),
                Some(true)
            ),
            ("acp-sub-1".into(), "invoke_subagent".into(), Some(true)),
        ]
    );
    let results: Vec<(String, String)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolResult(result) => {
                Some((result.id.to_utf8().unwrap(), result.name.to_utf8().unwrap()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            ("acp-read-1".into(), "read_file".into()),
            ("acp-cmd-1".into(), "run_command".into()),
            ("acp-mcp-1".into(), "github/search_issues".into()),
            ("acp-sub-1".into(), "invoke_subagent".into()),
        ]
    );
    let read_call = events
        .iter()
        .find_map(|event| match event {
            llm::Event::ToolCall(call) if call.id.as_str() == Some("acp-read-1") => Some(call),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        read_call.input,
        ycoding_schema::parse_json(r#"{"path":"src/main.rs"}"#).unwrap()
    );
    assert_eq!(
        read_call.provider_metadata,
        Some(
            ycoding_schema::parse_json(
                r#"{"antigravity":{"title":"Read src/main.rs","kind":"read","locations":[{"path":"src/main.rs","line":1}]}}"#
            )
            .unwrap()
        )
    );
    let outputs: Vec<(String, ycoding_schema::JsonValue, usize)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolResult(result) => {
                let output = result.output.as_ref().unwrap();
                assert!(result.provider_metadata.is_none());
                Some((
                    result.id.to_utf8().unwrap(),
                    output.structured.clone(),
                    output.content.len(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        outputs,
        vec![
            (
                "acp-read-1".into(),
                ycoding_schema::parse_json(r#"{"lines":1}"#).unwrap(),
                1
            ),
            (
                "acp-cmd-1".into(),
                ycoding_schema::parse_json(r#"{"exit":0}"#).unwrap(),
                0
            ),
            (
                "acp-mcp-1".into(),
                ycoding_schema::parse_json(r#"{"count":2}"#).unwrap(),
                0
            ),
            (
                "acp-sub-1".into(),
                ycoding_schema::parse_json(r#"{"sessions":["sub-ses-1"]}"#).unwrap(),
                0
            ),
        ]
    );
    client.close().await.unwrap();
}

async fn tool_frames(
    tools: &mut super::ProviderTools,
    permissions: &mut super::Permissions,
    updates: &[Value],
) -> Vec<Value> {
    let (tx, rx) = async_channel::unbounded();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    tools.next_step();
    let mut state = super::PumpState {
        text: false,
        reasoning: false,
        answered: false,
        notice: None,
        context: None,
        tools,
    };
    for update in updates {
        let update: schema::ToolCallUpdate = serde_json::from_value(update.clone()).unwrap();
        super::handle_tool_update(&tx, &mut state, &name_map, permissions, update)
            .await
            .unwrap();
    }
    drop(tx);
    let mut frames = Vec::new();
    while let Ok(frame) = rx.recv().await {
        frames
            .push(serde_json::from_str(&ycoding_schema::stringify_json(&frame.unwrap())).unwrap());
    }
    frames
}

#[compio::test]
async fn provider_tools_announce_once_started_and_carry_open_calls_into_the_next_step() {
    let mut tools = super::ProviderTools::default();
    let mut permissions = super::Permissions::default();
    let first = tool_frames(
        &mut tools,
        &mut permissions,
        &[
            json!({"toolCallId":"cmd","name":"run_command","title":"Run tests","kind":"execute","status":"pending"}),
            json!({"toolCallId":"cmd","rawInput":{"command":"cargo test"}}),
            json!({"toolCallId":"cmd","status":"in_progress"}),
            json!({"toolCallId":"later","title":"Never started","status":"pending"}),
        ],
    )
    .await;
    assert_eq!(
        first,
        vec![json!({
            "type":"tool-call","toolCallId":"cmd","toolName":"run_command",
            "input":"{\"command\":\"cargo test\"}","providerExecuted":true,
            "providerMetadata":{"antigravity":{"title":"Run tests","kind":"execute"}}
        })]
    );
    let second = tool_frames(
        &mut tools,
        &mut permissions,
        &[
            json!({"toolCallId":"cmd","status":"completed","rawOutput":"ok"}),
            json!({"toolCallId":"cmd","status":"completed","rawOutput":"ok"}),
        ],
    )
    .await;
    assert_eq!(
        second,
        vec![
            json!({
                "type":"tool-call","toolCallId":"cmd","toolName":"run_command",
                "input":"{\"command\":\"cargo test\"}","providerExecuted":true,
                "providerMetadata":{"antigravity":{"title":"Run tests","kind":"execute"}}
            }),
            json!({
                "type":"tool-result","toolCallId":"cmd","toolName":"run_command","providerExecuted":true,
                "result":{"type":"text","value":"ok"},
                "output":{"structured":{},"content":[{"type":"text","text":"ok"}]}
            }),
        ]
    );
    tools.retire();
    assert!(tools.open.is_empty());
    assert!(
        tool_frames(
            &mut tools,
            &mut permissions,
            &[json!({"toolCallId":"later","status":"completed"})],
        )
        .await
        .is_empty()
    );
}

#[compio::test]
async fn provider_tools_skip_bridged_calls_without_a_name_once_permission_tracks_them() {
    let mut tools = super::ProviderTools::default();
    let mut permissions = super::Permissions::default();
    permissions.insert_pending("bridged".into(), "read".into(), json!({"path":"a"}));
    let frames = tool_frames(
        &mut tools,
        &mut permissions,
        &[
            json!({"toolCallId":"bridged","status":"in_progress"}),
            json!({"toolCallId":"bridged","status":"completed","rawOutput":"done"}),
            json!({"toolCallId":"named","name":"mcp_ycoding_read","status":"in_progress","rawInput":{"path":"b"}}),
            json!({"toolCallId":"named","status":"completed"}),
        ],
    )
    .await;
    assert!(frames.is_empty());
}

#[compio::test]
async fn v1_pump_tracks_concurrent_provider_tools_and_closes_text_and_reasoning_blocks() {
    let (mut client, mut peer) = Peer::connect().await;
    let session: schema::SessionId = "fixture-session".into();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &[]).unwrap();
    let mut bridge = Bridge::open_with_names(&[], std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"search both"}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(64);
    let mut permissions = Default::default();
    let agent = async {
        let req = peer.read().await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Thinking"}}
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"conc-1",
                    "name":"search_web",
                    "title":"Search A",
                    "kind":"search",
                    "status":"in_progress",
                    "rawInput":{"query":"a"}
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"conc-2",
                    "name":"read_file",
                    "title":"Read B",
                    "kind":"read",
                    "status":"in_progress",
                    "rawInput":{"path":"b.txt"}
                }
            }
        }))
        .await;
        // Settle conc-2 before conc-1 (out-of-order concurrent completion)
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"conc-2",
                    "status":"completed",
                    "rawOutput":{"text":"hello"}
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"conc-1",
                    "status":"completed",
                    "rawOutput":{"hits":3}
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Combined answer"}}
            }
        }))
        .await;
        peer.respond(&req, json!({"stopReason":"end_turn"})).await;
    };
    let pumped = async {
        emit(&tx, json!({"type":"stream-start","warnings":[]}))
            .await
            .unwrap();
        let outcome = pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &[],
            &name_map,
            &mut permissions,
            &mut Default::default(),
            &tx,
        )
        .await
        .unwrap();
        let PromptOutcome::Finished {
            text,
            reasoning,
            response,
            context,
            ..
        } = outcome
        else {
            panic!("expected Finished");
        };
        finish_prompt(&tx, text, reasoning, response, context)
            .await
            .unwrap();
        drop(tx);
    };
    futures_util::join!(pumped, agent);
    let events = parse_emitted_events(rx).await;
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            llm::Event::StepStart { .. } => "step-start",
            llm::Event::ReasoningStart(_) => "reasoning-start",
            llm::Event::ReasoningDelta(_) => "reasoning-delta",
            llm::Event::ReasoningEnd(_) => "reasoning-end",
            llm::Event::TextStart(_) => "text-start",
            llm::Event::TextDelta(_) => "text-delta",
            llm::Event::TextEnd(_) => "text-end",
            llm::Event::ToolCall(_) => "tool-call",
            llm::Event::ToolResult(_) => "tool-result",
            llm::Event::StepFinish { .. } => "step-finish",
            llm::Event::Finish(_) => "finish",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "step-start",
            "reasoning-start",
            "reasoning-delta",
            "reasoning-end",
            "tool-call",
            "tool-call",
            "tool-result",
            "tool-result",
            "text-start",
            "text-delta",
            "text-end",
            "step-finish",
            "finish",
        ]
    );
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_pump_reports_provider_failures_and_leaves_unreported_tools_unsettled() {
    let (mut client, mut peer) = Peer::connect().await;
    let session: schema::SessionId = "fixture-session".into();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &[]).unwrap();
    let mut bridge = Bridge::open_with_names(&[], std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"run checks"}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(64);
    let mut permissions = Default::default();
    let agent = async {
        let req = peer.read().await;
        // Tool 1 explicitly fails
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"fail-1",
                    "name":"run_command",
                    "title":"Run failing command",
                    "kind":"execute",
                    "status":"in_progress",
                    "rawInput":{"command":"exit 1"}
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"fail-1",
                    "status":"failed",
                    "rawOutput":{"message":"command exited with status 1"}
                }
            }
        }))
        .await;
        // Tool 2 starts but prompt finishes without ever reporting completion
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"open-1",
                    "name":"search_web",
                    "title":"Unfinished search",
                    "kind":"search",
                    "status":"in_progress",
                    "rawInput":{"query":"pending"}
                }
            }
        }))
        .await;
        peer.respond(&req, json!({"stopReason":"end_turn"})).await;
    };
    let pumped = async {
        emit(&tx, json!({"type":"stream-start","warnings":[]}))
            .await
            .unwrap();
        let outcome = pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &[],
            &name_map,
            &mut permissions,
            &mut Default::default(),
            &tx,
        )
        .await
        .unwrap();
        let PromptOutcome::Finished {
            text,
            reasoning,
            response,
            context,
            ..
        } = outcome
        else {
            panic!("expected Finished");
        };
        finish_prompt(&tx, text, reasoning, response, context)
            .await
            .unwrap();
        drop(tx);
    };
    futures_util::join!(pumped, agent);
    let events = parse_emitted_events(rx).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, llm::Event::ToolResult(_))),
        "must never fabricate ToolResult for failed or unsettled provider tools"
    );
    let calls: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolCall(call) => Some(call.id.to_utf8().unwrap()),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec!["fail-1".to_owned(), "open-1".to_owned()]);
    let errors: Vec<(String, String, Option<ycoding_schema::JsonValue>)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolError {
                id, message, error, ..
            } => Some((
                id.to_utf8().unwrap(),
                message.to_utf8().unwrap(),
                error.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        errors,
        vec![(
            "fail-1".into(),
            "command exited with status 1".into(),
            Some(
                ycoding_schema::parse_json(r#"{"message":"command exited with status 1"}"#)
                    .unwrap()
            ),
        )]
    );
    client.close().await.unwrap();
}

#[compio::test]
async fn v1_pump_does_not_duplicate_bridged_ycoding_mcp_tools_from_session_updates() {
    let (mut client, mut peer) = Peer::connect().await;
    let session: schema::SessionId = "fixture-session".into();
    let name_map = NameMap::from_logical_names(ProviderKind::Antigravity, &["read"]).unwrap();
    let tools = vec![
        json!({"name":"read","description":"Read file","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}}),
    ];
    let definitions = vec![(
        "read".to_owned(),
        llm::ToolDefinition {
            name: "read".into(),
            description: "Read file".into(),
            input_schema: ycoding_schema::parse_json(
                r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
            )
            .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    )];
    let mut bridge = Bridge::open_with_names(&definitions, std::path::Path::new("/bin/sh"), false)
        .await
        .unwrap();
    let socket = bridge.relay().env[0].1.clone();
    let capability = bridge.relay().env[1].1.clone();
    let mut stream = compio::net::UnixStream::connect(&socket).await.unwrap();
    compio::io::AsyncWriteExt::write_all(&mut stream, capability.as_bytes().to_vec())
        .await
        .0
        .unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut mcp_read = std::pin::pin!(compio::io::compat::AsyncReadStream::new(read_half));
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".to_vec(),
    )
    .await
    .0
    .unwrap();
    let mut line = String::new();
    assert_ne!(mcp_read.read_line(&mut line).await.unwrap(), 0);
    compio::io::AsyncWriteExt::write_all(
        &mut write_half,
        b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".to_vec(),
    )
    .await
    .0
    .unwrap();

    let mut prompt = send_prompt(
        &client,
        &session,
        &[json!({"role":"user","content":[{"type":"text","text":"read bridged"}]})],
        &[0],
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(64);
    let mut permissions = Default::default();
    let agent = async {
        let _req = peer.read().await;
        // Agent sends tool_call notification for bridged ycoding tool before permission & bridge call
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"bridged-1",
                    "name":"mcp_ycoding_read",
                    "title":"Read file",
                    "kind":"read",
                    "status":"pending",
                    "rawInput":{"path":"Cargo.toml"}
                }
            }
        }))
        .await;
        peer.send(json!({
            "jsonrpc":"2.0","id":1,"method":"session/request_permission",
            "params":{
                "sessionId":"fixture-session",
                "toolCall":{"toolCallId":"bridged-1","name":"mcp_ycoding_read","args":{"path":"Cargo.toml"},"rawInput":{"path":"Cargo.toml"}},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
            }
        }))
        .await;
        let reply = peer.read().await;
        assert_eq!(reply["result"]["outcome"]["optionId"], "allow");
        peer.send(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"fixture-session",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"bridged-1",
                    "status":"in_progress"
                }
            }
        }))
        .await;
        compio::io::AsyncWriteExt::write_all(
            &mut write_half,
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"path\":\"Cargo.toml\"},\"_meta\":{\"toolUseId\":\"bridged-1\"}}}\n".to_vec(),
        )
        .await
        .0
        .unwrap();
    };
    let pumped = async {
        emit(&tx, json!({"type":"stream-start","warnings":[]}))
            .await
            .unwrap();
        let outcome = pump(
            &mut client,
            Some(&mut bridge),
            &mut prompt,
            &session,
            &tools,
            &name_map,
            &mut permissions,
            &mut Default::default(),
            &tx,
        )
        .await
        .unwrap();
        let PromptOutcome::Tools { calls, .. } = outcome else {
            panic!("expected Tools");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "bridged-1");
        emit(
            &tx,
            json!({
                "type": "tool-call",
                "toolCallId": calls[0].0,
                "toolName": "read",
                "input": calls[0].1.arguments.to_string(),
            }),
        )
        .await
        .unwrap();
        finish(&tx, "tool-calls", None, None).await.unwrap();
        drop(tx);
    };
    futures_util::join!(pumped, agent);
    let events = parse_emitted_events(rx).await;
    let tool_calls: Vec<(String, Option<bool>)> = events
        .iter()
        .filter_map(|event| match event {
            llm::Event::ToolCall(call) => {
                Some((call.id.to_utf8().unwrap(), call.provider_executed))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_calls, vec![("bridged-1".into(), None)]);
    client.close().await.unwrap();
}

#[test]
fn downstream_budget_follows_only_the_live_conversation_it_continues() {
    use crate::session::context_pressure::{Downstream, estimate};
    let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}]});
    let assistant =
        |text: &str| json!({"role":"assistant","content":[{"type":"text","text":text}]});
    let tools = vec![json!({"name":"read"})];
    let covered = vec![user("Old request"), assistant("Old answer")];
    let mut history = covered.clone();
    history.push(user("Next request"));
    let body = |tools: &[Value]| Body {
        system: "sys".into(),
        system_updates: Vec::new(),
        tools: tools.to_vec(),
        tool_payloads: None,
        history: history.clone(),
    };
    let selection = Selection::default();
    let pending = PendingBatch::default();
    let name_map = NameMap::default();
    let live_tools = Value::Array(tools.clone());
    let context = |client_closed| ResumeContext {
        client_closed,
        system: "sys",
        system_updates: &[],
        tools: &live_tools,
        selection: &selection.options,
        history: &covered,
        pending: &pending,
        name_map: &name_map,
        deferred_context: false,
    };
    let open = context(false);
    let closed = context(true);
    let tail = estimate(&Value::Array(vec![user("Next request")]).to_string());
    for used in [0, 330_000] {
        assert_eq!(
            outgoing(
                Some((
                    &open,
                    Some(Sample {
                        context: (used, 350_000),
                        covered: 2
                    })
                )),
                &body(&tools),
                &selection,
                &[1]
            ),
            Some(Downstream::Continued {
                used: used as i64,
                size: 350_000,
                added: Some(tail),
            })
        );
    }
    assert_eq!(
        outgoing(Some((&open, None)), &body(&tools), &selection, &[1]),
        None
    );
    assert_eq!(
        outgoing(
            Some((
                &open,
                Some(Sample {
                    context: (1_000, 350_000),
                    covered: 0
                })
            )),
            &body(&tools),
            &selection,
            &[1]
        ),
        Some(Downstream::Continued {
            used: 1_000,
            size: 350_000,
            added: Some(estimate(&Value::Array(history.clone()).to_string())),
        }),
        "a sample taken before a tool turn leaves the history it never saw uncovered"
    );
    let fresh = outgoing(None, &body(&tools), &selection, &[1]);
    let mut updated = body(&tools);
    updated.system_updates = vec!["x".repeat(400)];
    assert!(matches!(
        (outgoing(None, &updated, &selection, &[1]), fresh),
        (Some(Downstream::Fresh { bootstrap: with }), Some(Downstream::Fresh { bootstrap: without }))
            if with == without + 100
    ));
    let mut steered = body(&tools);
    steered.history.push(user("Second steer"));
    assert_eq!(
        outgoing(
            Some((
                &open,
                Some(Sample {
                    context: (330_000, 350_000),
                    covered: 2
                })
            )),
            &steered,
            &selection,
            &[1, 2]
        ),
        Some(Downstream::Continued {
            used: 330_000,
            size: 350_000,
            added: Some(estimate(
                &Value::Array(vec![user("Next request"), user("Second steer")]).to_string()
            )),
        }),
        "every promoted steer the continued prompt sends is budgeted"
    );
    assert!(matches!(fresh, Some(Downstream::Fresh { bootstrap }) if bootstrap > 0));
    assert_eq!(
        outgoing(
            Some((
                &closed,
                Some(Sample {
                    context: (900_000, 1_000_000),
                    covered: 2
                })
            )),
            &body(&tools),
            &selection,
            &[1]
        ),
        fresh,
        "a reconnect budgets the replay, not the closed conversation's occupancy"
    );
    let changed = vec![json!({"name":"read"}), json!({"name":"fixture_signal"})];
    for used in [1_000, 900_000] {
        assert_eq!(
            outgoing(
                Some((
                    &open,
                    Some(Sample {
                        context: (used, 1_000_000),
                        covered: 2
                    })
                )),
                &body(&changed),
                &selection,
                &[1]
            ),
            outgoing(None, &body(&changed), &selection, &[1]),
            "a tool change opens a fresh conversation whatever the old count was"
        );
    }
}

#[test]
fn downstream_sample_survives_a_turn_without_usage_and_dies_with_the_conversation() {
    use crate::session::context_pressure::{Downstream, estimate};
    let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}]});
    let assistant =
        |text: &str| json!({"role":"assistant","content":[{"type":"text","text":text}]});
    let tools = vec![json!({"name":"read"})];
    let sampled = [user("One"), assistant("Two")];
    let silent = vec![
        user("One"),
        assistant("Two"),
        user("Three"),
        assistant("Four"),
    ];
    let mut history = silent.clone();
    history.push(user("Five"));
    let body = Body {
        system: "sys".into(),
        system_updates: Vec::new(),
        tools: tools.clone(),
        tool_payloads: None,
        history,
    };
    let selection = Selection::default();
    let pending = PendingBatch::default();
    let name_map = NameMap::default();
    let live_tools = Value::Array(tools);
    let context = |client_closed| ResumeContext {
        client_closed,
        system: "sys",
        system_updates: &[],
        tools: &live_tools,
        selection: &selection.options,
        history: &silent,
        pending: &pending,
        name_map: &name_map,
        deferred_context: false,
    };
    let open = context(false);
    let mut sampling = Sampling::default();
    assert_eq!(
        outgoing(Some((&open, sampling.retained)), &body, &selection, &[2]),
        None,
        "a conversation never sampled has no downstream count to continue"
    );
    sampling.settle(Some((17_000, 129_000)), sampled.len());
    sampling.begin_turn();
    assert_eq!(sampling.settle(None, silent.len()), None);
    let tail = estimate(&Value::Array(body.history[sampled.len()..].to_vec()).to_string());
    assert_eq!(
        outgoing(Some((&open, sampling.retained)), &body, &selection, &[2]),
        Some(Downstream::Continued {
            used: 17_000,
            size: 129_000,
            added: Some(tail),
        }),
        "a turn without usage keeps the last reported count and budgets everything after it"
    );
    let fresh = outgoing(None, &body, &selection, &[2]);
    assert!(matches!(fresh, Some(Downstream::Fresh { .. })));
    assert_eq!(
        outgoing(
            Some((&context(true), sampling.retained)),
            &body,
            &selection,
            &[2]
        ),
        fresh,
        "a reconnect never inherits the closed conversation's count"
    );
}

#[test]
fn acp_turns_without_usage_keep_the_last_reported_pressure_and_its_cap() {
    use crate::session::context_pressure::{
        Capabilities, Downstream, Level, downstream_budget, hard_input_cap_tokens, level,
    };
    let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}]});
    let assistant =
        |text: &str| json!({"role":"assistant","content":[{"type":"text","text":text}]});
    let tools = vec![json!({"name":"read"})];
    let selection = Selection::default();
    let pending = PendingBatch::default();
    let name_map = NameMap::default();
    let live_tools = Value::Array(tools.clone());
    let turn_three = |covered: &[Value], sampling: &Sampling| {
        let mut history = covered.to_vec();
        history.push(user("five"));
        let body = Body {
            system: "sys".into(),
            system_updates: Vec::new(),
            tools: tools.clone(),
            tool_payloads: None,
            history,
        };
        let context = ResumeContext {
            client_closed: false,
            system: "sys",
            system_updates: &[],
            tools: &live_tools,
            selection: &selection.options,
            history: covered,
            pending: &pending,
            name_map: &name_map,
            deferred_context: false,
        };
        outgoing(
            Some((&context, sampling.retained)),
            &body,
            &selection,
            &[covered.iter().filter(|m| m["role"] == "user").count()],
        )
    };
    let configured = Capabilities {
        context_window_tokens: 500_000,
        max_output_tokens: 8_000,
        context_safety_margin_tokens: 10_000,
    };
    let policy = crate::session::compaction_policy::Resolved::default();
    let second = vec![
        user("one"),
        assistant("two"),
        user("three"),
        assistant("four"),
    ];

    for (used, expected) in [(120_000, Level::Normal), (345_000, Level::Mandatory)] {
        let mut sampling = Sampling::default();
        sampling.settle(Some((used, 350_000)), 2);
        sampling.begin_turn();
        assert_eq!(sampling.settle(None, second.len()), None);
        let outgoing = turn_three(&second, &sampling);
        assert!(matches!(
            outgoing,
            Some(Downstream::Continued { used: kept, size: 350_000, .. }) if kept == used as i64
        ));
        let (pressure, capabilities) = downstream_budget(configured, 900_000, outgoing);
        assert_eq!(capabilities.context_window_tokens, 350_000);
        assert_eq!(hard_input_cap_tokens(&capabilities), 340_000);
        assert!(pressure >= used as i64 && pressure < used as i64 + 100);
        assert_eq!(level(&capabilities, &policy, pressure), expected);
    }

    let mut sampling = Sampling::default();
    sampling.settle(Some((120_000, 350_000)), 2);
    sampling.begin_turn();
    sampling.settle(Some((0, 0)), second.len());
    assert_eq!(
        sampling.retained.map(|sample| sample.context),
        Some((120_000, 350_000)),
        "an unvalidated zero never replaces the retained sample"
    );

    let mut sampled = Sampling::default();
    sampled.settle(Some((86_900, 500_000)), 2);
    let after_read = |data: &str, text: &str| {
        let mut history = second.clone();
        history.insert(3, json!({"role":"tool","content":[{"type":"tool-result","toolName":"read","toolCallId":"read-1","output":{"type":"content","value":[
            {"type":"text","text":text},
            {"type":"image-data","mediaType":"image/png","data":data}
        ]}}]}));
        downstream_budget(configured, 900_000, turn_three(&history, &sampled)).0
    };
    let small = after_read("AAAA", "Image read successfully");
    assert!((86_900..87_100).contains(&small));
    assert_eq!(
        after_read(&"A".repeat(1_800_000), "Image read successfully"),
        small
    );
    assert_eq!(
        level(
            &configured,
            &policy,
            after_read("AAAA", &"x".repeat(1_800_000))
        ),
        Level::Mandatory
    );

    let mut measured_zero = Sampling::default();
    measured_zero.settle(Some((0, 350_000)), second.len());
    let Some(Downstream::Continued { used, size, added }) = turn_three(&second, &measured_zero)
    else {
        panic!("a measured zero continues the conversation");
    };
    assert_eq!((used, size), (0, 350_000));
    assert!(added.is_some_and(|tail| tail > 0));
}
