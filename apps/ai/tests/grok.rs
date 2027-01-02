use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use compio_ws::{
    accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use ycoding_ai::{
    auth::Credential,
    grok,
    llm::{self, FinishReason, Request},
    provider_error::Reason,
    route::{Executor, Route},
};
use ycoding_schema::parse_json;

const TOKEN: &str = "fixture-oauth-access";

fn model(address: std::net::SocketAddr, websocket: bool) -> llm::Model {
    let mut config = grok::Config::new(Credential::value(TOKEN));
    config.base_url = Some(format!("http://{address}/v1"));
    config.websocket = websocket;
    grok::model("grok-4.7", config)
}

fn request(model: llm::Model) -> Request {
    let mut request = Request::new(model);
    request.system = vec!["Be brief.".into()];
    request.messages = vec![llm::Message::user("check")];
    request.tools = vec![llm::ToolDefinition {
        name: "lookup".into(),
        description: "Look something up".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{"q":{"type":"string"}}}"#)
            .unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }];
    request.provider_options = Some(
        parse_json(
            r#"{"openai":{"store":true,"previousResponseId":"resp_0","promptCacheKey":"ses_grok","serviceTier":"priority","safetyIdentifier":"user-1","contextManagement":[{"type":"compaction","compact_threshold":1000}]}}"#,
        )
        .unwrap(),
    );
    request
}

fn frames(reasoning: &str, encrypted: &str, model: &str) -> Vec<String> {
    vec![
        json!({"type":"response.created","response":{"id":"resp_1","model":model,"status":"in_progress"}}).to_string(),
        json!({"type":"response.output_item.added","item":{"type":"reasoning","id":reasoning,"summary":[],"encrypted_content":encrypted}}).to_string(),
        json!({"type":"response.output_item.done","item":{"type":"reasoning","id":reasoning,"summary":[],"encrypted_content":encrypted}}).to_string(),
        json!({"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":""}}).to_string(),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"q\":\"grok\"}"}).to_string(),
        json!({"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{\"q\":\"grok\"}","status":"completed"}}).to_string(),
        json!({"type":"response.completed","response":{"id":"resp_1","model":model,"status":"completed","output":[
            {"type":"reasoning","id":reasoning,"summary":[],"encrypted_content":encrypted},
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{\"q\":\"grok\"}","status":"completed"}
        ],"usage":{"input_tokens":120,"input_tokens_details":{"cached_tokens":100},"output_tokens":30,"output_tokens_details":{"reasoning_tokens":20},"total_tokens":150}}}).to_string(),
    ]
}

fn text_frames(model: &str) -> Vec<String> {
    vec![
        json!({"type":"response.created","response":{"id":"resp_2","model":model,"status":"in_progress"}}).to_string(),
        json!({"type":"response.output_item.added","item":{"type":"message","id":"msg_1","role":"assistant","content":[]}}).to_string(),
        json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"done"}).to_string(),
        json!({"type":"response.output_item.done","item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"done","annotations":[]}]}}).to_string(),
        json!({"type":"response.incomplete","response":{"id":"resp_2","model":model,"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[
            {"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"done","annotations":[]}]}
        ],"usage":{"input_tokens":200,"output_tokens":5}}}).to_string(),
    ]
}

type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;
struct Capture(Seen);
impl server::Callback for Capture {
    fn on_request(
        self,
        request: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        let headers = request
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        self.0
            .lock()
            .unwrap()
            .push((request.uri().path().to_owned(), headers));
        Ok(response)
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn assert_grok_headers(headers: &[(String, String)]) {
    assert_eq!(
        header(headers, "authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    for forbidden in [
        "x-api-key",
        "openai-organization",
        "openai-project",
        "openai-beta",
        "chatgpt-account-id",
        "originator",
    ] {
        assert_eq!(header(headers, forbidden), None, "{forbidden}");
    }
}

fn assert_stateless_body(body: &Value) {
    assert_eq!(body["model"], "grok-4.7");
    assert_eq!(body["store"], false);
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(body["prompt_cache_key"], "ses_grok");
    assert_eq!(
        body["input"][0],
        json!({"role":"system","content":"Be brief."})
    );
    assert!(body.get("instructions").is_none(), "{body}");
    assert_eq!(body["tools"][0]["name"], "lookup");
    for removed in [
        "previous_response_id",
        "service_tier",
        "safety_identifier",
        "context_management",
        "prompt_cache_retention",
    ] {
        assert!(body.get(removed).is_none(), "{removed}: {body}");
    }
}

#[test]
fn the_openai_baseline_would_send_the_fields_grok_strips() {
    let route = Route::openai_responses();
    let mut baseline = request(route.model("gpt-5.5"));
    baseline.model = route.model("gpt-5.5");
    let body: Value =
        serde_json::from_str(&route.prepare(&baseline).unwrap().encoded_body).unwrap();
    assert_eq!(body["service_tier"], "priority", "{body}");
    assert_eq!(body["previous_response_id"], "resp_0", "{body}");
    let prepared = model("127.0.0.1:9".parse().unwrap(), false)
        .route
        .prepare(&request(model("127.0.0.1:9".parse().unwrap(), false)))
        .unwrap();
    assert_eq!(prepared.url.as_str(), "http://127.0.0.1:9/v1/responses");
    assert_stateless_body(&serde_json::from_str(&prepared.encoded_body).unwrap());
    assert_eq!(grok::BASE_URL, "https://api.x.ai/v1");
}

#[compio::test]
async fn websocket_steps_are_stateless_and_replay_encrypted_reasoning_unchanged() {
    compio::time::timeout(std::time::Duration::from_secs(20), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen: Seen = Arc::default();
        let capture = seen.clone();
        let server = compio::runtime::spawn(async move {
            let mut bodies = Vec::new();
            for step in 0..2 {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = accept_hdr_async(socket, Capture(capture.clone()))
                    .await
                    .unwrap();
                let sent = socket.next().await.unwrap().unwrap().into_text().unwrap();
                bodies.push(serde_json::from_str::<Value>(&sent).unwrap());
                let replies = if step == 0 {
                    frames("rs_1", "enc-opaque-1", "grok-4.7-0709")
                } else {
                    text_frames("grok-4.7-0709")
                };
                for frame in replies {
                    socket.send(Message::Text(frame.into())).await.unwrap();
                }
                let _ = socket.close(None).await;
            }
            bodies
        });
        let executor = Executor::new(Executor::http_client().unwrap());
        let mut req = request(model(address, true));
        let first = executor.generate(&req).await.unwrap();
        assert_eq!(first.finish_reason, FinishReason::ToolCalls);
        let usage = first.usage.clone().unwrap();
        assert_eq!(usage.input_tokens, Some(120.0));
        assert_eq!(usage.cache_read_input_tokens, Some(100.0));
        assert_eq!(usage.output_tokens, Some(30.0));
        assert_eq!(usage.reasoning_tokens, Some(20.0));
        let call = first
            .message
            .content
            .iter()
            .find_map(|part| match part {
                llm::Part::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(call.id.as_str(), Some("call_1"));
        assert_eq!(call.name.as_str(), Some("lookup"));
        assert_eq!(
            serde_json::to_value(ycoding_schema::stringify_json(&call.input)).unwrap(),
            json!("{\"q\":\"grok\"}")
        );
        let finish = first
            .events
            .iter()
            .find_map(|event| match event {
                llm::Event::Finish(finish) => Some(finish.clone()),
                _ => None,
            })
            .unwrap();
        let metadata: Value = serde_json::from_str(&ycoding_schema::stringify_json(
            finish.provider_metadata.as_ref().unwrap(),
        ))
        .unwrap();
        assert_eq!(metadata["grok"]["responseModel"], "grok-4.7-0709");
        assert_eq!(req.model.id.as_str(), Some("grok-4.7"));

        req.messages.push(first.message);
        req.messages.push(llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "call_1".into(),
                name: "lookup".into(),
                result: llm::ToolResultValue::Text(ycoding_schema::JsonValue::String(
                    "found".into(),
                )),
                cache: None,
                provider_executed: None,
                provider_metadata: None,
                output: None,
            })],
        ));
        let second = executor.generate(&req).await.unwrap();
        assert_eq!(second.finish_reason, FinishReason::Length);
        assert_eq!(second.usage.as_ref().unwrap().input_tokens, Some(200.0));
        assert_eq!(second.usage.as_ref().unwrap().cache_read_input_tokens, None);

        let bodies = server.await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        for ((path, headers), body) in seen.iter().zip(&bodies) {
            assert_eq!(path, "/v1/responses");
            assert_grok_headers(headers);
            assert_eq!(body["type"], "response.create");
            assert_stateless_body(body);
        }
        let earlier = bodies[0]["input"].as_array().unwrap();
        let input = bodies[1]["input"].as_array().unwrap();
        let first_difference = earlier
            .iter()
            .zip(input)
            .position(|(before, after)| before != after);
        assert_eq!(first_difference, None, "eligible prefix rewritten");
        assert!(input.len() > earlier.len());
        for stable in ["model", "tools", "include", "prompt_cache_key", "store"] {
            assert_eq!(bodies[0][stable], bodies[1][stable], "{stable}");
        }
        assert_eq!(input[1]["role"], "user");
        let reasoning = input
            .iter()
            .find(|item| item["type"] == "reasoning")
            .expect("reasoning replayed");
        assert_eq!(reasoning["id"], "rs_1");
        assert_eq!(reasoning["encrypted_content"], "enc-opaque-1");
        let call = input
            .iter()
            .find(|item| item["type"] == "function_call")
            .unwrap();
        assert_eq!(call["call_id"], "call_1");
        assert_eq!(call["arguments"], "{\"q\":\"grok\"}");
        assert_eq!(
            input.last().unwrap(),
            &json!({"type":"function_call_output","call_id":"call_1","output":"found"})
        );
    })
    .await
    .unwrap();
}

async fn read_request(socket: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let BufResult(res, chunk) = socket.read(Vec::with_capacity(4096)).await;
        let count = res.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return String::from_utf8(bytes).unwrap();
            }
        }
    }
}

fn parse(raw: &str) -> (String, Vec<(String, String)>, String) {
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let line = lines.next().unwrap().to_owned();
    let headers = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    (line, headers, body.to_owned())
}

async fn reply(socket: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    socket
        .write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
        .await
        .0
        .unwrap();
}

fn sse(frames: Vec<String>) -> String {
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

#[compio::test]
async fn sse_is_used_after_the_websocket_upgrade_is_refused_before_sending() {
    for refusal in ["404 Not Found", "426 Upgrade Required"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (line, headers, _) = parse(&read_request(&mut socket).await);
            assert_eq!(line, "GET /v1/responses HTTP/1.1");
            assert_grok_headers(&headers);
            reply(
                &mut socket,
                refusal,
                "application/json",
                r#"{"error":"no websocket"}"#,
            )
            .await;
            drop(socket);
            let (mut socket, _) = listener.accept().await.unwrap();
            let (line, headers, body) = parse(&read_request(&mut socket).await);
            reply(
                &mut socket,
                "200 OK",
                "text/event-stream",
                &sse(frames("rs_9", "enc-sse", "grok-4.7-0709")),
            )
            .await;
            (line, headers, body)
        });
        let executor = Executor::new(Executor::http_client().unwrap());
        let response = executor
            .generate(&request(model(address, true)))
            .await
            .unwrap();
        assert_eq!(response.finish_reason, FinishReason::ToolCalls);
        let (line, headers, body) = server.await.unwrap();
        assert_eq!(line, "POST /v1/responses HTTP/1.1");
        assert_grok_headers(&headers);
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["stream"], true);
        assert_stateless_body(&body);
    }
}

#[compio::test]
async fn refused_credentials_and_rate_limits_never_fall_back_to_sse() {
    for (status, reason) in [
        ("401 Unauthorized", Reason::Authentication),
        ("403 Forbidden", Reason::Authentication),
        ("429 Too Many Requests", Reason::RateLimit),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (line, _, _) = parse(&read_request(&mut socket).await);
            assert!(line.starts_with("GET /v1/responses"), "{line}");
            reply(
                &mut socket,
                status,
                "application/json",
                &format!(r#"{{"error":{{"message":"refused {TOKEN}"}}}}"#),
            )
            .await;
            drop(socket);
            let second =
                compio::time::timeout(std::time::Duration::from_millis(500), listener.accept())
                    .await;
            assert!(second.is_err(), "{status} fell back to another request");
        });
        let executor = Executor::new(Executor::http_client().unwrap());
        let error = executor
            .generate(&request(model(address, true)))
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(error.reason, reason, "{status}");
        assert!(!format!("{error:?} {error}").contains(TOKEN), "{status}");
    }
}

#[compio::test]
async fn http_transport_reports_provider_errors_without_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (line, headers, body) = parse(&read_request(&mut socket).await);
        assert_eq!(line, "POST /v1/responses HTTP/1.1");
        assert_grok_headers(&headers);
        assert_stateless_body(&serde_json::from_str(&body).unwrap());
        reply(
            &mut socket,
            "200 OK",
            "text/event-stream",
            &sse(vec![
                json!({"type":"response.created","response":{"id":"resp_3","model":"grok-4.7","status":"in_progress"}}).to_string(),
                json!({"type":"response.failed","response":{"id":"resp_3","status":"failed","error":{"code":"server_error","message":format!("upstream failed for {TOKEN}")}}}).to_string(),
            ]),
        )
        .await;
    });
    let executor = Executor::new(Executor::http_client().unwrap());
    let outcome = executor.generate(&request(model(address, false))).await;
    server.await.unwrap();
    let rendered = match outcome {
        Ok(response) => {
            assert_eq!(response.finish_reason, FinishReason::Error);
            format!("{:?}", response.events)
        }
        Err(error) => format!("{error:?} {error}"),
    };
    assert!(rendered.contains("upstream failed"), "{rendered}");
    assert!(!rendered.contains(TOKEN), "{rendered}");
}

#[compio::test]
async fn xai_superset_stream_settles_without_rejecting_listed_field_types() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (_line, _headers, _body) = parse(&read_request(&mut socket).await);
        reply(
            &mut socket,
            "200 OK",
            "text/event-stream",
            &sse(vec![
                json!({"sequence_number":0,"type":"response.created","response":{"id":"resp_1","model":"grok-4.7","object":"response","status":"in_progress","output":[],"temperature":0.7,"top_p":0.95,"store":false,"parallel_tool_calls":true,"usage":null}}).to_string(),
                json!({"sequence_number":1,"type":"response.in_progress","response":{"id":"resp_1","model":"grok-4.7","object":"response","status":"in_progress","output":[],"usage":null}}).to_string(),
                json!({"sequence_number":2,"type":"response.output_item.added","item":{"type":"message","id":"msg_1","role":"assistant","content":[]}}).to_string(),
                json!({"sequence_number":3,"type":"response.content_part.added","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":""}}).to_string(),
                json!({"sequence_number":4,"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":"0","delta":"pong","logprobs":[]}).to_string(),
                json!({"sequence_number":5,"type":"response.output_text.done","item_id":"msg_1","output_index":0,"content_index":0,"text":"pong"}).to_string(),
                json!({"sequence_number":6,"type":"response.content_part.done","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":"pong","annotations":[]}}).to_string(),
                json!({"sequence_number":7,"type":"response.output_item.done","item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"pong","annotations":[]}],"status":"completed"}}).to_string(),
                json!({"sequence_number":8,"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"pong","annotations":[]}],"status":"completed"}],"usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":0},"output_tokens":5,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":15,"cost_in_usd_ticks":100,"num_sources_used":0,"num_server_side_tools_used":0}}}).to_string(),
            ]),
        )
        .await;
    });
    let executor = Executor::new(Executor::http_client().unwrap());
    let response = executor
        .generate(&request(model(address, false)))
        .await
        .unwrap();
    server.await.unwrap();
    assert_eq!(response.finish_reason, FinishReason::Stop);
    let text: String = response
        .events
        .iter()
        .filter_map(|event| match event {
            llm::Event::TextDelta(delta) => delta.text.as_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(text, "pong");
}

#[compio::test]
async fn websocket_validation_rejection_is_not_malformed_model_output() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let capture = seen.clone();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(socket, Capture(capture)).await.unwrap();
        let sent = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let body: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(body["type"], "response.create");
        assert_stateless_body(&body);
        let detail =
            json!({"code":"400","error":format!("Argument not supported: fixture {TOKEN}")});
        let frame = json!({"error":{"type":"api_error","message":format!("Request validation error: {detail}")}});
        socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
    });
    let executor = Executor::new(Executor::http_client().unwrap());
    let outcome = executor.generate(&request(model(address, true))).await;
    server.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "/v1/responses");
    assert_grok_headers(&seen[0].1);
    let error = outcome.unwrap_err();
    assert_eq!(error.reason, Reason::InvalidRequest);
    assert!(error.message.contains("Argument not supported: fixture"));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
}

fn grok_parser() -> Box<dyn ycoding_ai::route::StreamParser> {
    let req = request(model("127.0.0.1:9".parse().unwrap(), false));
    req.model.route.protocol.parser(&req)
}

#[test]
fn untyped_keepalives_neither_finish_nor_release_pending_calls() {
    let mut parser = grok_parser();
    let pending = parse_json(r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"c","name":"lookup","arguments":"{}"}}"#).unwrap();
    assert!(parser.push(&pending).unwrap().is_empty());
    for frame in ["{}", r#"{"error":null}"#, r#"{"message":"ping"}"#] {
        assert!(parser.push(&parse_json(frame).unwrap()).unwrap().is_empty());
    }
    assert!(parser.finish().unwrap_err().is_missing_terminal());
}

#[test]
fn xai_error_envelopes_keep_provider_details_and_classification() {
    for (frame, reason, message) in [
        (
            r#"{"error":{"code":429,"message":"slow down"}}"#,
            Reason::RateLimit,
            "slow down",
        ),
        (
            r#"{"type":"error","status_code":401,"error":"expired"}"#,
            Reason::Authentication,
            "expired",
        ),
        (
            r#"{"type":"response.failed","response":{"error":"Gateway failed"}}"#,
            Reason::UnknownProvider,
            "Gateway failed",
        ),
    ] {
        let error = grok_parser().push(&parse_json(frame).unwrap()).unwrap_err();
        assert_eq!(error.reason, reason, "{frame}");
        assert!(error.message.contains(message));
    }
}

#[test]
fn xai_usage_omits_unreported_counters_without_losing_numeric_siblings() {
    let mut parser = grok_parser();
    let frame = parse_json(r#"{"type":"response.completed","response":{"usage":{"input_tokens":12,"input_tokens_details":{"cached_tokens":null,"cache_write_tokens":0},"output_tokens":null,"output_tokens_details":{"reasoning_tokens":3},"total_tokens":"unknown"}}}"#).unwrap();
    let response = llm::Response::from_events(parser.push(&frame).unwrap()).unwrap();
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert_eq!(response.usage, parser.reported_usage());
    let usage = response.usage.unwrap();
    assert_eq!(usage.input_tokens, Some(12.0));
    assert_eq!(usage.cache_read_input_tokens, None);
    assert_eq!(usage.cache_write_input_tokens, Some(0.0));
    assert_eq!(usage.output_tokens, None);
    assert_eq!(usage.reasoning_tokens, Some(3.0));
    assert_eq!(usage.total_tokens, None);
}

#[test]
fn xai_output_index_keeps_summary_and_encryption_on_one_item() {
    let mut parser = grok_parser();
    let mut events = Vec::new();
    let added = parse_json(r#"{"type":"response.output_item.added","output_index":3,"item":{"type":"reasoning","id":"rs_1"}}"#).unwrap();
    let mut conflicting = grok_parser();
    conflicting.push(&added).unwrap();
    let wrong = parse_json(r#"{"type":"response.reasoning_summary_text.delta","output_index":3,"item_id":"wrong","summary_index":0,"delta":"Considering."}"#).unwrap();
    assert!(conflicting.push(&wrong).is_err());
    events.extend(parser.push(&added).unwrap());
    for frame in [
        r#"{"type":"response.reasoning_summary_text.delta","output_index":3,"summary_index":0,"delta":"Considering."}"#,
        r#"{"type":"response.output_item.done","output_index":3,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"opaque"}}"#,
        r#"{"type":"response.completed","response":{"id":"resp_1"}}"#,
    ] {
        events.extend(parser.push(&parse_json(frame).unwrap()).unwrap());
    }
    let response = llm::Response::from_events(events).unwrap();
    let [llm::Part::Reasoning(part)] = response.message.content.as_slice() else {
        panic!("expected one reasoning item");
    };
    assert_eq!(part.text.as_str(), Some("Considering."));
    let metadata: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        part.provider_metadata.as_ref().unwrap(),
    ))
    .unwrap();
    assert_eq!(metadata["openai"]["itemId"], "rs_1");
    assert_eq!(metadata["openai"]["reasoningEncryptedContent"], "opaque");
}

#[test]
fn grok_still_requires_valid_terminal_frames_and_openai_stays_strict() {
    for frame in [
        r#"{"type":false}"#,
        r#"{"type":"response.completed","response":null}"#,
        r#"{"type":"response.completed","response":{"output":"bad"}}"#,
        r#"{"type":"response.completed","response":{"error":{"message":"failed"}}}"#,
        r#"{"type":"response.completed","response":{"output":[{"type":"function_call","call_id":"c","name":"lookup","status":false,"arguments":{}}]}}"#,
    ] {
        assert_eq!(
            grok_parser()
                .push(&parse_json(frame).unwrap())
                .unwrap_err()
                .reason,
            Reason::InvalidProviderOutput
        );
    }
    let route = Route::openai_responses();
    for frame in [
        r#"{"error":{"message":"rejected"}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":null}}}"#,
        "{}",
    ] {
        let mut parser = route.protocol.parser(&Request::new(route.model("fixture")));
        assert_eq!(
            parser.push(&parse_json(frame).unwrap()).unwrap_err().reason,
            Reason::InvalidProviderOutput
        );
    }
}

#[test]
fn numeric_item_ids_and_string_content_indices_preserve_text_boundaries() {
    let mut parser = grok_parser();
    let mut events = Vec::new();
    for frame in [
        r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1"}}"#,
        r#"{"type":"response.output_text.delta","item_id":1,"output_index":0,"content_index":"0","delta":"A"}"#,
        r#"{"type":"response.output_text.delta","item_id":1,"output_index":0,"content_index":"1","delta":"B"}"#,
        r#"{"type":"response.completed","response":{"output":[{"type":"message","id":"msg_1","content":[{"type":"output_text","text":"A"},{"type":"output_text","text":"B"}]}]}}"#,
    ] {
        events.extend(parser.push(&parse_json(frame).unwrap()).unwrap());
    }
    let response = llm::Response::from_events(events).unwrap();
    assert_eq!(response.message.content.len(), 2);
    assert_eq!(response.text().as_str(), Some("AB"));
}

#[test]
fn object_arguments_are_not_discarded_or_allowed_to_override_streamed_input() {
    let end = parse_json(r#"{"type":"response.completed","response":{"output":[{"type":"function_call","id":"fc","call_id":"call","name":"lookup","arguments":{"q":"final"}}]}}"#).unwrap();
    let mut parser = grok_parser();
    let response = llm::Response::from_events(parser.push(&end).unwrap()).unwrap();
    assert_eq!(response.finish_reason, FinishReason::ToolCalls);
    let [llm::Part::ToolCall(call)] = response.message.content.as_slice() else {
        panic!("expected one tool call");
    };
    assert_eq!(call.input, parse_json(r#"{"q":"final"}"#).unwrap());

    let mut parser = grok_parser();
    let done = parse_json(r#"{"type":"response.function_call_arguments.done","item_id":"fc","arguments":{"q":"different"}}"#).unwrap();
    assert!(parser.push(&done).unwrap().is_empty());
    assert_eq!(
        parser.push(&end).unwrap_err().reason,
        Reason::InvalidProviderOutput
    );
}

#[test]
fn websocket_message_strips_stream_stream_options_background_and_type() {
    let body = parse_json(
        r#"{"type":"custom","model":"grok-4.7","stream":true,"stream_options":{"include_usage":true},"background":true,"store":false,"input":[]}"#,
    )
    .unwrap();
    let frame = ycoding_ai::openai_responses::websocket_message(&body).unwrap();
    let frame: Value = serde_json::from_str(&ycoding_schema::stringify_json(&frame)).unwrap();
    assert_eq!(frame["type"], "response.create");
    assert_eq!(frame["model"], "grok-4.7");
    assert_eq!(frame["store"], false);
    assert_eq!(frame["input"], json!([]));
    for key in ["stream", "stream_options", "background"] {
        assert!(frame.get(key).is_none());
    }
}

#[test]
fn grok_schema_contract_classifies_grpc_schema_validation_without_remapping_other_errors() {
    for frame in [
        r#"{"error":{"type":"api_error","message":"gRPC error: Invalid request content: Schema validation failed: standard_violation"}}"#,
        r#"{"type":"error","error":{"code":"api_error","message":"gRPC error: Invalid request content: Schema validation failed"}}"#,
        r#"{"type":"response.failed","response":{"error":{"type":"api_error","message":"gRPC error: Invalid request content: Schema validation failed"}}}"#,
    ] {
        let error = grok_parser().push(&parse_json(frame).unwrap()).unwrap_err();
        assert_eq!(error.reason, Reason::InvalidRequest, "{frame}");
        assert!(
            error.message.contains("Schema validation failed"),
            "{frame}"
        );
    }

    // Generic gRPC errors and authentication refusals are never remapped to InvalidRequest
    for (frame, expected) in [
        (
            r#"{"error":{"type":"api_error","message":"gRPC error: Internal server error"}}"#,
            Reason::ProviderInternal,
        ),
        (
            r#"{"error":{"code":401,"type":"api_error","message":"gRPC error: Invalid request content: Schema validation failed"}}"#,
            Reason::Authentication,
        ),
        (
            r#"{"type":"error","status_code":403,"error":{"type":"api_error","message":"gRPC error: Invalid request content: Schema validation failed"}}"#,
            Reason::Authentication,
        ),
    ] {
        let error = grok_parser().push(&parse_json(frame).unwrap()).unwrap_err();
        assert_eq!(error.reason, expected, "{frame}");
    }
}
