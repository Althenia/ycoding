use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use compio_ws::{accept_async, tungstenite::Message};
use futures_util::StreamExt;
use ycoding_ai::{
    auth::{Auth, Credential},
    llm::{self, Request},
    providers::{self, Config, OpenAIConfig, Transport},
    route::{Executor, Route},
};
use ycoding_schema::{parse_json, stringify_json};

async fn read_request(socket: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let BufResult(res, chunk) = socket.read(Vec::with_capacity(1024)).await;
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

#[compio::test]
async fn recorded_chat_matches_exact_request_and_late_usage() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/openai-chat-text.json")).unwrap();
    let expected = fixture["request"]["body"].as_str().unwrap().to_owned();
    let body = fixture["response"]["body"].as_str().unwrap().to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let actual = read_request(&mut socket).await;
        assert_eq!(actual.split_once("\r\n\r\n").unwrap().1, expected);
        socket
            .write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ))
            .await
            .0
            .unwrap();
        for byte in body.bytes() {
            socket.write_all([byte]).await.0.unwrap();
        }
    });
    let mut route = Route::openai_chat();
    route.endpoint.base_url = format!("http://{address}/v1");
    route.auth = Auth::bearer(Credential::value("fixture"));
    let mut request = Request::new(route.model("gpt-4o-mini"));
    request.system = vec!["You are concise.".into()];
    request.messages = vec![llm::Message::user("Say hello in one short sentence.")];
    request.generation.max_tokens = Some(20.0);
    request.generation.temperature = Some(0.0);
    let response = Executor::new(Executor::http_client().unwrap())
        .generate(&request)
        .await
        .unwrap();
    server.await.unwrap();
    assert_eq!(response.text().as_str(), Some("Hello!"));
    let usage = response.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.cache_read_input_tokens,
            usage.output_tokens,
            usage.reasoning_tokens
        ),
        (Some(22.0), Some(0.0), Some(2.0), Some(0.0))
    );
}

#[compio::test]
async fn responses_websocket_wire_replay_and_terminal_do_not_require_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release_tx, release_rx) = futures_channel::oneshot::channel();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let body: serde_json::Value = serde_json::from_str(&message).unwrap();
        assert_eq!(body["type"], "response.create");
        assert!(body.get("stream").is_none());
        assert_eq!(body["metadata"]["fixture"], true);
        let first = body;
        assert_eq!(first["prompt_cache_options"]["mode"], "explicit");
        socket.send(Message::Text(r#"{"type":"response.output_item.done","item":{"type":"message","id":"msg","content":[{"type":"output_text","text":"answer"}]}}"#.into())).await.unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"resp_1"}}"#.into(),
            ))
            .await
            .unwrap();
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let body: serde_json::Value = serde_json::from_str(&message).unwrap();
        assert_eq!(body["previous_response_id"], "resp_1");
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
        assert_eq!(body["input"][0]["content"][0]["text"], "next");
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"resp_2"}}"#.into(),
            ))
            .await
            .unwrap();
        let second = body;
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let third: serde_json::Value = serde_json::from_str(&message).unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"resp_3","status":"completed"}}"#
                    .into(),
            ))
            .await
            .unwrap();
        release_rx.await.unwrap();
        (first, second, third)
    });
    let mut common = Config::new(Auth::bearer(Credential::value("fixture")));
    common.base_url = Some(format!("http://{address}/v1"));
    common.defaults.http.body = Some(parse_json(r#"{"metadata":{"fixture":true}}"#).unwrap());
    let model = providers::openai(
        "gpt-5.6",
        OpenAIConfig {
            common,
            organization: None,
            project: None,
            transport: Transport::WebSocket,
        },
    );
    let mut request = Request::new(model);
    request.system.push("fixed policy".into());
    request.cache = ycoding_ai::cache::Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(ycoding_ai::cache::MessageStrategy::Tail(50)),
        ttl_seconds: None,
    };
    request.messages = vec![llm::Message::user("hello")];
    request.provider_options=Some(parse_json(r#"{"openai":{"store":false,"promptCacheOptions":{"mode":"explicit","ttl":"30m"},"responsesWebSocket":{"sessionKey":"fixture-session","fingerprint":"same","messageBoundary":1}}}"#).unwrap());
    let executor = Executor::new(Executor::http_client().unwrap());
    let response = executor.generate(&request).await.unwrap();
    assert_eq!(response.text().as_str(), Some("answer"));
    request.messages.push(response.message);
    request.messages.push(llm::Message::user("next"));
    request.provider_options=Some(parse_json(r#"{"openai":{"store":false,"promptCacheOptions":{"mode":"explicit","ttl":"30m"},"responsesWebSocket":{"sessionKey":"fixture-session","fingerprint":"same","messageBoundary":3}}}"#).unwrap());
    let response = executor.generate(&request).await.unwrap();
    assert_eq!(response.text().as_str(), Some(""));
    request.messages.push(response.message);
    request.messages.push(llm::Message::user("after update"));
    request.http.body =
        Some(parse_json(r#"{"metadata":{"fixture":false},"truncation":"auto"}"#).unwrap());
    request.provider_options=Some(parse_json(r#"{"openai":{"store":false,"promptCacheOptions":{"mode":"explicit","ttl":"30m"},"responsesWebSocket":{"sessionKey":"fixture-session","fingerprint":"same","messageBoundary":5}}}"#).unwrap());
    executor.generate(&request).await.unwrap();
    release_tx.send(()).unwrap();
    let (first, second, third) = server.await.unwrap();
    assert_eq!(second["metadata"], first["metadata"]);
    assert_eq!(
        second["prompt_cache_options"],
        first["prompt_cache_options"]
    );
    assert!(third.get("previous_response_id").is_none(), "{third}");
    assert_eq!(third["metadata"]["fixture"], false);
    assert_eq!(third["truncation"], "auto");
    assert_eq!(third["input"][0]["role"], "system");
    assert_eq!(third["input"][1], first["input"][1]);
    assert_eq!(third["input"][2]["content"][0]["text"], "answer");
    assert_eq!(third["input"][3], second["input"][0]);
    assert_eq!(third["input"][4]["content"][0]["text"], "after update");
    let encoded = stringify_json(&request.model.route.prepare(&request).unwrap().wire_body);
    assert!(encoded.contains("metadata"));
}

#[compio::test]
async fn recorded_responses_matches_schema_order_and_preserves_encrypted_replay() {
    let expected = include_str!("fixtures/openai-responses-reasoning-request.json")
        .trim()
        .to_owned();
    let body = include_str!("fixtures/openai-responses-reasoning.sse").to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let actual = read_request(&mut socket).await;
        assert_eq!(actual.split_once("\r\n\r\n").unwrap().1, expected);
        socket
            .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}", body.len()))
            .await
            .0
            .unwrap();
    });
    let mut common = Config::new(Auth::bearer(Credential::value("fixture")));
    common.base_url = Some(format!("http://{address}/v1"));
    let model = providers::openai(
        "gpt-5.5",
        OpenAIConfig {
            common,
            organization: None,
            project: None,
            transport: Transport::Http,
        },
    );
    let mut request = Request::new(model);
    request.system = vec![
        "Show concise reasoning when the provider supports visible reasoning summaries.".into(),
    ];
    request.messages = vec![llm::Message::user(
        "Think briefly, then reply exactly with: Hello!",
    )];
    request.generation.max_tokens = Some(120.0);
    request.provider_options=Some(parse_json(r#"{"openai":{"store":false,"include":["reasoning.encrypted_content"],"reasoningEffort":"low","reasoningSummary":"auto","textVerbosity":"low"}}"#).unwrap());
    let response = Executor::new(Executor::http_client().unwrap())
        .generate(&request)
        .await
        .unwrap();
    server.await.unwrap();
    assert_eq!(response.text().as_str(), Some("Hello!"));
    let usage = response.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.reasoning_tokens,
            usage.cache_read_input_tokens
        ),
        (Some(31.0), Some(21.0), Some(13.0), Some(0.0))
    );
    request.messages.push(response.message);
    let replay = stringify_json(&request.model.route.prepare(&request).unwrap().body);
    assert!(replay.contains("encrypted_content"));
    assert!(!replay.contains("item_reference"));
}

#[compio::test]
async fn stored_responses_socket_never_overrides_the_validated_history_boundary() {
    compio::time::timeout(std::time::Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let mut frames = Vec::new();
            for index in 1..=3 {
                let raw = socket.next().await.unwrap().unwrap().into_text().unwrap();
                let frame: serde_json::Value = serde_json::from_str(&raw).unwrap();
                assert_eq!(frame["type"], "response.create");
                assert_eq!(frame["store"], true);
                frames.push(frame);
                let reply = serde_json::json!({"type":"response.completed","response":{"id":format!("socket-{index}"),"status":"completed","output":[{"type":"message","id":"msg","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answer"}]}]}});
                socket.send(Message::Text(reply.to_string().into())).await.unwrap();
            }
            frames
        });
        let mut route = Route::openai_responses_websocket();
        route.endpoint.base_url = format!("http://{address}/v1");
        route.auth = Auth::bearer(Credential::value("fixture"));
        let mut request = Request::new(route.model("gpt-6.3-astra"));
        request.cache = ycoding_ai::cache::Policy::None;
        let executor = Executor::new(Executor::http_client().unwrap());
        let mut prompt = llm::Message::user("same words");
        prompt.id = Some("old".into());
        request.messages.push(prompt);
        let mut expected = Vec::new();
        for index in 0..3 {
            let mut options = serde_json::json!({"openai":{"store":true,"responsesWebSocket":{"sessionKey":"stored-boundary","fingerprint":"same","messageBoundary":request.messages.len()}}});
            if index == 1 {
                request.messages[0].id = Some("new".into());
                request.messages[0].metadata = Some(parse_json(r#"{"scope":"updated"}"#).unwrap());
            }
            if index == 2 {
                options["openai"]["previousResponseId"] = "verified-by-core".into();
                options["openai"]["continuationInputStart"] = 4.into();
            }
            request.provider_options = Some(parse_json(&options.to_string()).unwrap());
            let prepared = route.prepare(&request).unwrap();
            let mut body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
            body.as_object_mut().unwrap().remove("stream");
            body["type"] = "response.create".into();
            expected.push(body);
            let response = executor.generate(&request).await.unwrap();
            assert_eq!(response.text().as_str(), Some("answer"));
            request.messages.push(response.message);
            request.messages.push(llm::Message::user("next"));
        }
        let frames = server.await.unwrap();
        assert!(frames[1].get("previous_response_id").is_none(), "{}", frames[1]);
        assert_eq!(frames[1]["input"].as_array().unwrap().len(), 3);
        assert_eq!(frames[2]["previous_response_id"], "verified-by-core");
        assert_eq!(frames[2]["input"].as_array().unwrap().len(), 1);
        assert_eq!(frames, expected);
    }).await.unwrap();
}

#[test]
fn stored_responses_body_settings_cannot_replace_continuation_or_storage_policy() {
    let mut accepted = Vec::new();
    for route in [
        Route::openai_responses(),
        Route::openai_responses_websocket(),
    ] {
        let mut request = Request::new(route.model("gpt-6.3-astra"));
        request.messages = vec![llm::Message::user("first"), llm::Message::user("next")];
        request.model.defaults.http.body =
            Some(parse_json(r#"{"metadata":{"tag":"kept"}}"#).unwrap());
        for (policy, equal, conflicts) in [
            (
                r#"{"openai":{"store":true,"previousResponseId":"verified","continuationInputStart":1}}"#,
                r#"{"store":true,"previous_response_id":"verified"}"#,
                [
                    r#"{"previous_response_id":"other"}"#,
                    r#"{"previous_response_id":null}"#,
                    r#"{"store":false}"#,
                ],
            ),
            (
                r#"{"openai":{"store":true}}"#,
                r#"{"store":true}"#,
                [
                    r#"{"previous_response_id":"stale"}"#,
                    r#"{"store":null}"#,
                    r#"{"store":false}"#,
                ],
            ),
            (
                r#"{"openai":{"store":false}}"#,
                r#"{"store":false}"#,
                [
                    r#"{"previous_response_id":"stale"}"#,
                    r#"{"store":true}"#,
                    r#"{"store":"false"}"#,
                ],
            ),
        ] {
            request.provider_options = Some(parse_json(policy).unwrap());
            request.http.body = None;
            let expected = route.prepare(&request).unwrap().wire_body;
            request.http.body = Some(parse_json(equal).unwrap());
            let prepared = route.prepare(&request).unwrap();
            assert_eq!(prepared.wire_body, expected);
            assert!(
                prepared
                    .encoded_body
                    .contains(r#""metadata":{"tag":"kept"}"#)
            );
            for overlay in conflicts {
                request.http.body = Some(parse_json(overlay).unwrap());
                match route.prepare(&request) {
                    Ok(_) => accepted.push((route.id.clone(), policy, overlay)),
                    Err(error) => assert_eq!(
                        error.reason,
                        ycoding_ai::provider_error::Reason::InvalidRequest
                    ),
                }
            }
        }
    }
    let mut config = Config::new(Auth::None);
    config.base_url = Some("https://fixture.invalid/v1".into());
    config.defaults.http.body =
        Some(parse_json(r#"{"store":false,"previous_response_id":"custom"}"#).unwrap());
    let model = providers::compatible(
        "fixture",
        ycoding_schema::provider::Id("custom".into()),
        config,
        providers::Api::Responses,
    )
    .unwrap();
    let mut request = Request::new(model);
    request.messages.push(llm::Message::user("next"));
    let wire = request.model.route.prepare(&request).unwrap();
    assert!(
        wire.encoded_body
            .contains(r#""previous_response_id":"custom""#)
    );
    assert!(wire.encoded_body.contains(r#""store":false"#));
    assert!(
        accepted.is_empty(),
        "accepted conflicting settings: {accepted:?}"
    );
}
