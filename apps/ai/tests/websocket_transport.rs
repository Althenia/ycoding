use compio::net::TcpListener;
use compio_ws::{
    accept_async, accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::{FutureExt, StreamExt};
use std::sync::Arc;
struct AssertHeaders;
impl server::Callback for AssertHeaders {
    fn on_request(
        self,
        request: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        assert_eq!(request.uri().path(), "/v1/messages");
        assert_eq!(request.headers()["x-api-key"], "fixture-key");
        Ok(response)
    }
}
use ycoding_ai::{
    auth::{Auth, Credential, ProviderAuth},
    llm::Request,
    providers::{self, Config, OpenAIConfig, Transport},
    route::{Executor, Route},
    websocket::{Continuation, JsonTransport, SessionMetadata},
};
use ycoding_schema::{parse_json, stringify_json};

fn prepared(address: std::net::SocketAddr) -> ycoding_ai::route::Prepared {
    let route = Route::anthropic_compatible(
        format!("http://{address}/v1"),
        None,
        ProviderAuth::ApiKey(Credential::value("fixture-key")),
    )
    .unwrap();
    route
        .prepare(&Request::new(route.model("claude-sonnet-4-5")))
        .unwrap()
}
#[compio::test]
async fn websocket_actual_headers_text_binary_and_normal_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(socket, AssertHeaders).await.unwrap();
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert_eq!(message, r#"{"type":"response.create","input":"hello"}"#);
        socket
            .send(Message::Text("text frame".into()))
            .await
            .unwrap();
        socket
            .send(Message::Binary("ไทย".as_bytes().to_vec().into()))
            .await
            .unwrap();
        socket.close(None).await.unwrap();
    });
    let transport = JsonTransport::new(|_| {
        Ok(parse_json(r#"{"type":"response.create","input":"hello"}"#).unwrap())
    });
    let mut connection = transport.open(&prepared(address), None).await.unwrap();
    assert_eq!(
        connection.next().await.unwrap().as_deref(),
        Some("text frame")
    );
    assert_eq!(connection.next().await.unwrap().as_deref(), Some("ไทย"));
    assert!(connection.next().await.unwrap().is_none());
    drop(connection);
    server.await.unwrap();
}
fn continuation() -> Continuation {
    Continuation {
        session: Arc::new(|request| {
            Some(SessionMetadata {
                key: "fixture-session".into(),
                fingerprint: request.model.id.as_str().unwrap().into(),
                message_boundary: if request.messages.is_empty() { 0 } else { 1 },
                full_replay: false,
            })
        }),
        replay_message: Arc::new(|_, count| {
            Ok(parse_json(if count==0 {r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"hello"}]}"#}else {r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"hello"},{"role":"assistant","content":"answer"}]}"#}).unwrap())
        }),
        delta_message: Arc::new(|_, _| {
            Ok(parse_json(r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"next"}]}"#).unwrap())
        }),
        normalize_output: Arc::new(|item| Some(item.clone())),
    }
}

#[compio::test]
async fn continuation_reuses_connection_and_rejects_expired_without_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        assert!(
            !socket
                .next()
                .await
                .unwrap()
                .unwrap()
                .into_text()
                .unwrap()
                .contains("previous_response_id")
        );
        socket.send(Message::Text(r#"{"type":"response.output_item.done","item":{"role":"assistant","content":"answer"}}"#.into())).await.unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"response_1"}}"#.into(),
            ))
            .await
            .unwrap();
        let continued = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert_eq!(
            continued,
            r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"next"}],"previous_response_id":"response_1"}"#
        );
        socket
            .send(Message::Text(
                r#"{"type":"error","error":{"message":"previous_response_id expired fixture-key"}}"#.into(),
            ))
            .await
            .unwrap();
    });
    let mut transport = JsonTransport::new(|_| {
        Ok(parse_json(r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"hello"}]}"#).unwrap())
    });
    transport.continuation = Some(continuation());
    let prepared = prepared(address);
    let mut first = transport.open(&prepared, None).await.unwrap();
    assert!(
        first
            .next()
            .await
            .unwrap()
            .unwrap()
            .contains("output_item.done")
    );
    assert!(
        first
            .next()
            .await
            .unwrap()
            .unwrap()
            .contains("response.completed")
    );
    drop(first);
    let mut request = Request::new(prepared_model(address));
    request
        .messages
        .push(ycoding_ai::llm::Message::user("next"));
    let prepared = request.model.route.prepare(&request).unwrap();
    let mut second = transport.open(&prepared, None).await.unwrap();
    let error = second.next().await.unwrap_err();
    assert_eq!(error.transport_kind, Some("websocket-continuation"));
    assert!(error.message.contains("expired"));
    assert!(!format!("{error:?} {error}").contains("fixture-key"));
    drop(second);
    server.await.unwrap();
}
fn prepared_model(address: std::net::SocketAddr) -> ycoding_ai::llm::Model {
    Route::anthropic_compatible(
        format!("http://{address}/v1"),
        None,
        ProviderAuth::ApiKey(Credential::value("fixture-key")),
    )
    .unwrap()
    .model("claude-sonnet-4-5")
}

#[compio::test]
async fn session_close_before_terminal_reopens_without_previous_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        socket.next().await.unwrap().unwrap();
        socket.send(Message::Text(r#"{"type":"response.output_item.done","item":{"role":"assistant","content":"answer"}}"#.into())).await.unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"response_1"}}"#.into(),
            ))
            .await
            .unwrap();
        let continued = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(continued.contains("previous_response_id"), "{continued}");
        socket
            .send(Message::Text(
                r#"{"type":"response.output_text.delta","delta":"draft"}"#.into(),
            ))
            .await
            .unwrap();
        socket.close(None).await.unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        let replay = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(!replay.contains("previous_response_id"), "{replay}");
        socket
            .send(Message::Text(
                r#"{"type":"response.completed","response":{"id":"response_2"}}"#.into(),
            ))
            .await
            .unwrap();
    });
    let mut transport = JsonTransport::new(|_| {
        Ok(parse_json(r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"hello"}]}"#).unwrap())
    });
    transport.continuation = Some(continuation());
    let mut first = transport.open(&prepared(address), None).await.unwrap();
    assert!(
        first
            .next()
            .await
            .unwrap()
            .unwrap()
            .contains("output_item.done")
    );
    assert!(
        first
            .next()
            .await
            .unwrap()
            .unwrap()
            .contains("response.completed")
    );
    drop(first);
    let mut request = Request::new(prepared_model(address));
    request
        .messages
        .push(ycoding_ai::llm::Message::user("next"));
    let prepared = request.model.route.prepare(&request).unwrap();
    let mut second = transport.open(&prepared, None).await.unwrap();
    assert!(second.next().await.unwrap().unwrap().contains("draft"));
    assert_eq!(
        second.next().await.unwrap_err().transport_kind,
        Some("close")
    );
    drop(second);
    let mut third = transport.open(&prepared, None).await.unwrap();
    assert!(third.next().await.unwrap().unwrap().contains("response_2"));
    server.await.unwrap();
}

#[compio::test]
async fn full_replay_does_not_send_previous_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = compio::runtime::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        for _ in 0..2 {
            let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(!message.contains("previous_response_id"));
            socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"response_1"}}"#.into(),
                ))
                .await
                .unwrap();
        }
    });
    let mut transport =
        JsonTransport::new(|_| Ok(parse_json(r#"{"type":"response.create","input":[]}"#).unwrap()));
    let mut config = continuation();
    config.session = Arc::new(|_| {
        Some(SessionMetadata {
            key: "fixture".into(),
            fingerprint: "same".into(),
            message_boundary: 0,
            full_replay: true,
        })
    });
    transport.continuation = Some(config);
    for _ in 0..2 {
        let mut connection = transport.open(&prepared(address), None).await.unwrap();
        assert!(connection.next().await.unwrap().is_some());
        drop(connection);
    }
    server.await.unwrap();
    assert_eq!(stringify_json(&parse_json("{}").unwrap()), "{}");
}

#[compio::test]
async fn capacity_overflow_evicts_settled_not_active_connections() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (controls_tx, controls_rx) = futures_channel::oneshot::channel();
    let server = compio::runtime::spawn(async move {
        let mut tasks = Vec::new();
        let mut controls = Vec::new();
        for _ in 0..65 {
            let (socket, _) = listener.accept().await.unwrap();
            let (send, response) = futures_channel::oneshot::channel();
            let (closed_tx, closed) = futures_channel::oneshot::channel();
            controls.push((send, closed));
            tasks.push(compio::runtime::spawn(async move {
                let mut socket = accept_async(socket).await.unwrap();
                socket.next().await.unwrap().unwrap();
                enum Outcome {
                    Response(Result<(), futures_channel::oneshot::Canceled>),
                    Closed,
                }
                let outcome = futures_util::select! {
                    response = response.fuse() => Outcome::Response(response),
                    _ = socket.next().fuse() => Outcome::Closed,
                };
                if let Outcome::Response(Ok(())) = outcome {
                    socket
                        .send(Message::Text(
                            r#"{"type":"response.completed","response":{"id":"done"}}"#.into(),
                        ))
                        .await
                        .unwrap();
                    let _ = socket.next().await;
                }
                let _ = closed_tx.send(());
            }));
        }
        controls_tx.send(controls).unwrap();
        for task in tasks {
            task.await.unwrap();
        }
    });
    let mut transport = JsonTransport::new(|_| Ok(parse_json("{}").unwrap()));
    let mut config = continuation();
    config.session = Arc::new(|request| {
        Some(SessionMetadata {
            key: request.id.as_ref().unwrap().as_str().unwrap().into(),
            fingerprint: "same".into(),
            message_boundary: 0,
            full_replay: false,
        })
    });
    transport.continuation = Some(config);
    let mut connections = Vec::new();
    for index in 0..65 {
        let mut request = Request::new(prepared_model(address));
        request.id = Some(format!("session-{index}").into());
        let prepared = request.model.route.prepare(&request).unwrap();
        connections.push(transport.open(&prepared, None).await.unwrap());
    }
    let mut controls = controls_rx.await.unwrap();
    let (send, closed) = controls.pop().unwrap();
    send.send(()).unwrap();
    let mut last = connections.pop().unwrap();
    assert!(
        last.next()
            .await
            .unwrap()
            .unwrap()
            .contains("response.completed")
    );
    drop(last);
    assert!(
        compio::time::timeout(std::time::Duration::from_secs(2), closed)
            .await
            .is_ok(),
        "settled overflow connection was retained"
    );
    assert!(
        controls
            .iter_mut()
            .all(|(_, closed)| matches!(closed.try_recv(), Ok(None))),
        "active connection evicted"
    );
    drop(connections);
    drop(controls);
    server.await.unwrap();
}

#[compio::test]
async fn idle_timer_closes_retained_socket_without_closing_active_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (release, ready) = futures_channel::oneshot::channel();
    let (idle_closed_tx, idle_closed) = futures_channel::oneshot::channel();
    let server = compio::runtime::spawn(async move {
        let (active, _) = listener.accept().await.unwrap();
        let mut active = accept_async(active).await.unwrap();
        active.next().await.unwrap().unwrap();
        let active = compio::runtime::spawn(async move {
            let mut ready = ready.fuse();
            let mut pings = 0;
            enum ActiveEvent {
                Message(Option<Result<Message, compio_ws::tungstenite::Error>>),
                Ready,
            }
            loop {
                let event = futures_util::select! {
                    message = active.next().fuse() => ActiveEvent::Message(message),
                    _ = ready => ActiveEvent::Ready,
                };
                match event {
                    ActiveEvent::Message(message) => match message.unwrap().unwrap() {
                        Message::Ping(bytes) => {
                            pings += 1;
                            active.send(Message::Pong(bytes)).await.unwrap();
                        }
                        other => panic!("active connection changed before release: {other:?}"),
                    },
                    ActiveEvent::Ready => {
                        active
                            .send(Message::Text(
                                r#"{"type":"response.completed","response":{"id":"active"}}"#
                                    .into(),
                            ))
                            .await
                            .unwrap();
                        break;
                    }
                }
            }
            pings
        });
        let (idle, _) = listener.accept().await.unwrap();
        let mut idle = accept_async(idle).await.unwrap();
        idle.next().await.unwrap().unwrap();
        idle.send(Message::Text(
            r#"{"type":"response.completed","response":{"id":"idle"}}"#.into(),
        ))
        .await
        .unwrap();
        let mut pings = 0;
        while let Some(message) = idle.next().await {
            match message.unwrap() {
                Message::Ping(bytes) => {
                    pings += 1;
                    idle.send(Message::Pong(bytes)).await.unwrap();
                }
                Message::Close(_) => break,
                other => panic!("unexpected idle message: {other:?}"),
            }
        }
        idle_closed_tx.send(pings).unwrap();
        active.await.unwrap()
    });
    let mut transport = JsonTransport::new(|_| Ok(parse_json("{}").unwrap()));
    let mut config = continuation();
    config.session = Arc::new(|request| {
        Some(SessionMetadata {
            key: request.id.as_ref().unwrap().as_str().unwrap().into(),
            fingerprint: "same".into(),
            message_boundary: 0,
            full_replay: false,
        })
    });
    transport.continuation = Some(config);
    let mut request = Request::new(prepared_model(address));
    request.id = Some("active".into());
    let mut active = transport
        .open(&request.model.route.prepare(&request).unwrap(), None)
        .await
        .unwrap();
    request.id = Some("idle".into());
    let mut idle = transport
        .open(&request.model.route.prepare(&request).unwrap(), None)
        .await
        .unwrap();
    idle.next().await.unwrap().unwrap();
    drop(idle);
    assert!(
        compio::time::timeout(std::time::Duration::from_secs(75), idle_closed)
            .await
            .unwrap()
            .unwrap()
            >= 2
    );
    release.send(()).unwrap();
    assert!(
        active
            .next()
            .await
            .unwrap()
            .unwrap()
            .contains("response.completed")
    );
    drop(active);
    assert!(server.await.unwrap() >= 2);
}

#[compio::test]
async fn websocket_non_terminal_error_preserves_previous_response_anchor() {
    use ycoding_ai::{auth::Auth, llm, route::Executor};

    compio::time::timeout(std::time::Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (release_tx, release_rx) = futures_channel::oneshot::channel();
        let server = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();

            let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let first: serde_json::Value = serde_json::from_str(&first).unwrap();
            assert!(first.get("previous_response_id").is_none());
            socket
                .send(Message::Text(
                    r#"{"type":"response.output_item.done","item":{"type":"message","id":"msg_1","content":[{"type":"output_text","text":"answer"}]}}"#.into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"message","id":"msg_1","content":[{"type":"output_text","text":"answer"}]}]}}"#.into(),
                ))
                .await
                .unwrap();

            let second = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let second: serde_json::Value = serde_json::from_str(&second).unwrap();
            assert_eq!(second["previous_response_id"], "resp_1");
            socket
                .send(Message::Text(
                    r#"{"type":"error","status":500,"error":{"code":"server_error","message":"temporary overload"}}"#.into(),
                ))
                .await
                .unwrap();

            let third_raw = loop {
                match socket.next().await {
                    Some(Ok(Message::Ping(bytes))) => {
                        let _ = socket.send(Message::Pong(bytes)).await;
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Text(text))) => {
                        let text = text.to_string();
                        socket
                            .send(Message::Text(
                                r#"{"type":"response.completed","response":{"id":"resp_2","status":"completed","output":[]}}"#.into(),
                            ))
                            .await
                            .unwrap();
                        release_rx.await.unwrap();
                        break text;
                    }
                    _ => {
                        let (reconnected, _) = listener.accept().await.unwrap();
                        let mut reconnected = accept_async(reconnected).await.unwrap();
                        let text = reconnected
                            .next()
                            .await
                            .unwrap()
                            .unwrap()
                            .into_text()
                            .unwrap()
                            .to_string();
                        reconnected
                            .send(Message::Text(
                                r#"{"type":"response.completed","response":{"id":"resp_2","status":"completed","output":[]}}"#.into(),
                            ))
                            .await
                            .unwrap();
                        release_rx.await.unwrap();
                        break text;
                    }
                }
            };
            serde_json::from_str::<serde_json::Value>(&third_raw).unwrap()
        });

        let mut route = Route::openai_responses_websocket();
        route.endpoint.base_url = format!("http://{address}/v1");
        route.auth = Auth::bearer(Credential::value("fixture-key"));
        let model = route.model("gpt-5.6");
        let executor = Executor::new(Executor::http_client().unwrap());

        let mut req = Request::new(model);
        req.messages = vec![llm::Message::user("hello")];
        req.provider_options = Some(
            parse_json(
                r#"{"openai":{"store":false,"responsesWebSocket":{"sessionKey":"ws-error-anchor","fingerprint":"same","messageBoundary":1}}}"#,
            )
            .unwrap(),
        );
        let first = executor.generate(&req).await.unwrap();
        assert_eq!(first.text().as_str(), Some("answer"));

        req.messages.push(first.message);
        req.messages.push(llm::Message::user("next"));
        req.provider_options = Some(
            parse_json(
                r#"{"openai":{"store":false,"responsesWebSocket":{"sessionKey":"ws-error-anchor","fingerprint":"same","messageBoundary":3}}}"#,
            )
            .unwrap(),
        );
        let err = executor.generate(&req).await.unwrap_err();
        assert_eq!(err.status, Some(500));

        executor.generate(&req).await.unwrap();
        release_tx.send(()).unwrap();
        let third = server.await.unwrap();
        assert_eq!(
            third["previous_response_id"], "resp_1",
            "retry after non-terminal error must preserve previous_response_id anchor: {third}"
        );
        assert_eq!(
            third["input"].as_array().unwrap().len(),
            1,
            "retry should send incremental delta instead of full replay: {third}"
        );
        assert_eq!(third["input"][0]["content"][0]["text"], "next");
    })
    .await
    .unwrap();
}

#[compio::test]
async fn websocket_incremental_handles_reformatted_function_call_arguments_and_stateless_reasoning()
{
    use ycoding_ai::{auth::Auth, llm, route::Executor};

    compio::time::timeout(std::time::Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (release_tx, release_rx) = futures_channel::oneshot::channel();
        let server = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();

            let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let first: serde_json::Value = serde_json::from_str(&first).unwrap();
            assert!(first.get("previous_response_id").is_none());
            for frame in [
                r#"{"type":"response.output_item.added","item":{"type":"reasoning","id":"rs_1","encrypted_content":null}}"#,
                r#"{"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"plan"}"#,
                r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"plan"}],"encrypted_content":null}}"#,
                r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":""}}"#,
                r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{ \"a\": 1, \"b\": 2 }"}"#,
                r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{ \"a\": 1, \"b\": 2 }","status":"completed"}}"#,
                r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"plan"}],"encrypted_content":null},{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{ \"a\": 1, \"b\": 2 }","status":"completed"}]}}"#,
            ] {
                socket.send(Message::Text(frame.into())).await.unwrap();
            }

            let second = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let second: serde_json::Value = serde_json::from_str(&second).unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"resp_2","status":"completed","output":[]}}"#.into(),
                ))
                .await
                .unwrap();
            release_rx.await.unwrap();
            second
        });

        let mut route = Route::openai_responses_websocket();
        route.endpoint.base_url = format!("http://{address}/v1");
        route.auth = Auth::bearer(Credential::value("fixture-key"));
        let model = route.model("gpt-5.6");
        let executor = Executor::new(Executor::http_client().unwrap());

        let mut req = Request::new(model);
        req.messages = vec![llm::Message::user("check")];
        req.provider_options = Some(
            parse_json(
                r#"{"openai":{"store":false,"responsesWebSocket":{"sessionKey":"ws-norm","fingerprint":"same","messageBoundary":1}}}"#,
            )
            .unwrap(),
        );
        let first = executor.generate(&req).await.unwrap();
        assert_eq!(first.finish_reason, llm::FinishReason::ToolCalls);

        req.messages.push(first.message);
        req.messages.push(llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "call_1".into(),
                name: "lookup".into(),
                result: llm::ToolResultValue::Text(ycoding_schema::JsonValue::String("done".into())),
                cache: None,
                provider_executed: None,
                provider_metadata: None,
                output: None,
            })],
        ));
        req.provider_options = Some(
            parse_json(
                r#"{"openai":{"store":false,"responsesWebSocket":{"sessionKey":"ws-norm","fingerprint":"same","messageBoundary":3}}}"#,
            )
            .unwrap(),
        );

        executor.generate(&req).await.unwrap();
        release_tx.send(()).unwrap();
        let second = server.await.unwrap();
        assert_eq!(
            second["previous_response_id"], "resp_1",
            "expected incremental continuation with previous_response_id, got: {second}"
        );
        assert_eq!(
            second["input"],
            serde_json::json!([{
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "done"
            }]),
            "expected delta-only input containing tool output: {second}"
        );
    })
    .await
    .unwrap();
}

#[compio::test]
async fn websocket_upgrade_http_errors_preserve_status_headers_and_redaction() {
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
    };
    use ycoding_ai::provider_error::{AuthenticationKind, Reason};

    for (status_line, extra_headers, body, expected_reason, expected_code, expected_retry_ms) in [
        (
            "401 Unauthorized",
            "X-Request-ID: ws-req-401\r\nX-Should-Retry: false\r\n",
            r#"{"error":{"code":"invalid_api_key","message":"bad fixture-key"}}"#,
            Reason::Authentication,
            "invalid_api_key",
            None,
        ),
        (
            "429 Too Many Requests",
            "X-Request-ID: ws-req-429\r\nRetry-After: 12\r\nX-Should-Retry: true\r\n",
            r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#,
            Reason::RateLimit,
            "rate_limit_exceeded",
            Some(12_000.0),
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let BufResult(res, _) = socket.read(Vec::with_capacity(2048)).await;
            let _ = res.unwrap();
            let reply = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply).await.0.unwrap();
        });
        let transport = JsonTransport::new(|_| {
            Ok(parse_json(r#"{"type":"response.create","input":"hello"}"#).unwrap())
        });
        let error = match transport.open(&prepared(address), None).await {
            Ok(_) => panic!("expected upgrade HTTP failure"),
            Err(error) => error,
        };
        server.await.unwrap();
        assert_eq!(error.reason, expected_reason, "{status_line}");
        assert_eq!(error.code.as_deref(), Some(expected_code), "{status_line}");
        assert_eq!(error.retry_after_ms, expected_retry_ms, "{status_line}");
        let http = error.http.as_ref().expect("http context preserved");
        if expected_reason == Reason::Authentication {
            assert_eq!(error.status, Some(401));
            assert_eq!(error.authentication_kind, Some(AuthenticationKind::Invalid));
            assert_eq!(error.should_retry, Some(false));
            assert_eq!(http.request_id.as_deref(), Some("ws-req-401"));
            assert!(!format!("{error:?} {error}").contains("fixture-key"));
        } else {
            assert_eq!(error.status, Some(429));
            assert_eq!(error.should_retry, Some(true));
            assert_eq!(http.request_id.as_deref(), Some("ws-req-429"));
        }
    }
}

#[compio::test]
async fn previous_response_not_found_code_and_connection_limit_reset_session() {
    for (error_frame, expected_kind) in [
        (
            r#"{"type":"error","error":{"code":"previous_response_not_found","message":"stale state"}}"#,
            "websocket-continuation",
        ),
        (
            r#"{"type":"error","error":{"code":"websocket_connection_limit_reached","message":"60 minute connection limit reached"}}"#,
            "websocket-reconnect",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            socket.next().await.unwrap().unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"response.output_item.done","item":{"role":"assistant","content":"answer"}}"#
                        .into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"response_1"}}"#.into(),
                ))
                .await
                .unwrap();
            let continued = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(continued.contains("previous_response_id"), "{continued}");
            socket
                .send(Message::Text(error_frame.into()))
                .await
                .unwrap();

            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let replay = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(
                !replay.contains("previous_response_id"),
                "session must reset without previous_response_id: {replay}"
            );
            socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"response_2"}}"#.into(),
                ))
                .await
                .unwrap();
        });
        let mut transport = JsonTransport::new(|_| {
            Ok(parse_json(r#"{"type":"response.create","model":"fixture","input":[{"role":"user","content":"hello"}]}"#).unwrap())
        });
        transport.continuation = Some(continuation());
        let mut first = transport.open(&prepared(address), None).await.unwrap();
        assert!(first.next().await.unwrap().is_some());
        assert!(first.next().await.unwrap().is_some());
        drop(first);

        let mut request = Request::new(prepared_model(address));
        request
            .messages
            .push(ycoding_ai::llm::Message::user("next"));
        let prepared = request.model.route.prepare(&request).unwrap();
        let mut second = transport.open(&prepared, None).await.unwrap();
        let error = second.next().await.unwrap_err();
        assert_eq!(error.transport_kind, Some(expected_kind), "{error_frame}");
        drop(second);

        let mut third = transport.open(&prepared, None).await.unwrap();
        assert!(third.next().await.unwrap().unwrap().contains("response_2"));
        drop(third);
        server.await.unwrap();
    }
}

async fn answer(socket: &mut compio_ws::WebSocketStream<compio::net::TcpStream>, id: &str) {
    socket
        .send(Message::Text(
            format!(r#"{{"type":"response.completed","response":{{"id":"{id}","status":"completed","output":[{{"type":"message","id":"msg","status":"completed","role":"assistant","content":[{{"type":"output_text","text":"answer"}}]}}]}}}}"#).into(),
        ))
        .await
        .unwrap();
}

fn step_model(address: std::net::SocketAddr, key: &str) -> ycoding_ai::llm::Model {
    let mut common = Config::new(Auth::bearer(Credential::value(key)));
    common.base_url = Some(format!("http://{address}/v1"));
    providers::openai(
        "gpt-5.6",
        OpenAIConfig {
            common,
            organization: None,
            project: None,
            transport: Transport::WebSocket,
        },
    )
}

fn step_options(boundary: usize) -> Option<ycoding_schema::JsonValue> {
    Some(parse_json(&format!(r#"{{"openai":{{"store":false,"responsesWebSocket":{{"sessionKey":"step-session","fingerprint":"same","messageBoundary":{boundary}}}}}}}"#)).unwrap())
}

async fn two_steps(second_key: &str, connections: usize) -> Vec<(usize, String)> {
    compio::time::timeout(std::time::Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = compio::runtime::spawn(async move {
            let mut received = Vec::new();
            for connection in 0..connections {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = accept_async(socket).await.unwrap();
                while received.len() < 2 {
                    let Some(Ok(Message::Text(message))) = socket.next().await else {
                        break;
                    };
                    received.push((connection, message.to_string()));
                    answer(&mut socket, &format!("resp_{}", received.len())).await;
                }
            }
            received
        });
        let executor = Executor::new(Executor::http_client().unwrap());
        let mut request = Request::new(step_model(address, "fixture-key"));
        request
            .messages
            .push(ycoding_ai::llm::Message::user("hello"));
        request.provider_options = step_options(1);
        let response = executor.generate(&request).await.unwrap();
        request.model = step_model(address, second_key);
        request.messages.push(response.message);
        request
            .messages
            .push(ycoding_ai::llm::Message::user("next"));
        request.provider_options = step_options(3);
        executor.generate(&request).await.unwrap();
        server.await.unwrap()
    })
    .await
    .expect("the second Step did not reach the provider")
}

#[compio::test]
async fn a_model_built_for_the_next_step_continues_on_the_same_connection() {
    let received = two_steps("fixture-key", 1).await;
    assert_eq!(received.len(), 2, "the next Step opened another connection");
    assert_eq!(received[1].0, 0);
    let body = parse_json(&received[1].1).unwrap();
    assert!(
        stringify_json(&body).contains(r#""previous_response_id":"resp_1""#),
        "{}",
        received[1].1
    );
    assert!(!received[1].1.contains("hello"), "{}", received[1].1);
}

#[compio::test]
async fn another_credential_opens_a_new_connection_and_sends_everything() {
    let received = two_steps("replaced-key", 2).await;
    assert_eq!(received[1].0, 1);
    assert!(
        !received[1].1.contains("previous_response_id"),
        "{}",
        received[1].1
    );
    assert!(received[1].1.contains("hello"), "{}", received[1].1);
}
