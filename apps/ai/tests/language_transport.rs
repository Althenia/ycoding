use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::{
    Error,
    llm::{self, Event, Request},
    route::{
        Executor, LanguageAttempt, LanguageFuture, LanguageParts, ProcessInput, Route, Transport,
    },
};
use ycoding_schema::{JsonValue, parse_json};

struct Language {
    input: Mutex<Vec<ProcessInput>>,
    parts: Mutex<Option<LanguageParts>>,
}

impl LanguageAttempt for Language {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            self.input.lock().unwrap().push(input);
            self.parts
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| Error::output("synthetic startup failure"))
        })
    }
}

fn fixture() -> (
    async_channel::Sender<Result<JsonValue, Error>>,
    Arc<Language>,
    Request,
) {
    let (send, parts) = async_channel::bounded(4);
    let language = Arc::new(Language {
        input: Mutex::new(Vec::new()),
        parts: Mutex::new(Some(LanguageParts::from(parts))),
    });
    let mut route = Route::openai_chat();
    route.transport = Transport::Language(language.clone());
    let mut request = Request::new(route.model("fixture-model"));
    request.messages.push(llm::Message::user("Hello"));
    request.model.defaults.provider_options =
        Some(parse_json(r#"{"fixture":{"selected":true}}"#).unwrap());
    request.caller = Some(llm::Caller {
        session_id: "ses_language".into(),
        agent: "build".into(),
        message_id: "msg_language".into(),
    });
    (send, language, request)
}

fn part(text: &str) -> Result<JsonValue, Error> {
    Ok(parse_json(text).unwrap())
}

#[compio::test]
async fn language_transport_delivers_parts_before_the_producer_finishes() {
    let (send, language, request) = fixture();
    send.send(part(
        r#"{"choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}"#,
    ))
    .await
    .unwrap();
    let mut stream = Executor::new(Executor::http_client().unwrap())
        .stream(&request)
        .await
        .unwrap();
    let text = compio::time::timeout(Duration::from_secs(5), async {
        loop {
            match stream.next().await.unwrap() {
                Some(Event::TextDelta(delta)) => break delta.text,
                Some(_) => {}
                None => panic!("stream ended before its first text part"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(text.as_str(), Some("Hello"));
    {
        let input = language.input.lock().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0].model.as_str(), Some("fixture-model"));
        assert_eq!(input[0].options, request.model.defaults.provider_options);
        assert_eq!(input[0].caller, request.caller);
        let JsonValue::Object(body) = &input[0].body else {
            panic!("lowered request object")
        };
        assert_eq!(
            body.get(&"model".into()),
            Some(&JsonValue::String("fixture-model".into()))
        );
        assert_eq!(
            body.get(&"messages".into()),
            Some(&parse_json(r#"[{"role":"user","content":"Hello"}]"#).unwrap())
        );
    }
    send.send(part(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}"#)).await.unwrap();
    drop(send);
    let mut finished = 0;
    while let Some(event) = stream.next().await.unwrap() {
        if let Event::Finish(finish) = event {
            finished += 1;
            let usage = finish.usage.unwrap();
            assert_eq!(usage.input_tokens, Some(7.0));
            assert_eq!(usage.output_tokens, Some(3.0));
            assert_eq!(usage.total_tokens, Some(10.0));
        }
    }
    assert_eq!(finished, 1);
}

#[compio::test]
async fn dropping_the_language_stream_closes_its_owned_receiver() {
    let (send, _, request) = fixture();
    let stream = Executor::new(Executor::http_client().unwrap())
        .stream(&request)
        .await
        .unwrap();
    assert!(!send.is_closed());
    drop(stream);
    compio::time::timeout(Duration::from_secs(5), send.closed())
        .await
        .unwrap();
}

#[compio::test]
async fn language_startup_failure_does_not_create_a_successful_stream() {
    let (_, language, request) = fixture();
    language.parts.lock().unwrap().take();
    let result = Executor::new(Executor::http_client().unwrap())
        .stream(&request)
        .await;
    let Err(error) = result else {
        panic!("startup failure created a stream")
    };
    assert_eq!(error.message, "synthetic startup failure");
    assert_eq!(language.input.lock().unwrap().len(), 1);
}

#[compio::test]
async fn language_failure_after_visible_output_remains_an_error() {
    let (send, _, request) = fixture();
    send.send(part(
        r#"{"choices":[{"index":0,"delta":{"content":"Partial"},"finish_reason":null}]}"#,
    ))
    .await
    .unwrap();
    send.send(Err(Error::output("synthetic stream failure")))
        .await
        .unwrap();
    let mut stream = Executor::new(Executor::http_client().unwrap())
        .stream(&request)
        .await
        .unwrap();
    let mut visible = false;
    loop {
        match stream.next().await {
            Ok(Some(Event::TextDelta(delta))) => {
                assert_eq!(delta.text.as_str(), Some("Partial"));
                visible = true;
            }
            Ok(Some(Event::Finish(_))) => panic!("failed stream completed successfully"),
            Ok(Some(_)) => {}
            Ok(None) => panic!("failed stream ended without its error"),
            Err(error) => {
                assert!(visible);
                assert_eq!(error.message, "synthetic stream failure");
                break;
            }
        }
    }
    assert!(send.is_closed());
}

const EXECUTE: &str = "<｜ tool▁calls▁begin｜ ><｜ tool▁call▁begin｜ >function<｜ tool▁sep｜ >execute\n{\"code\":\"return 42\"}<｜ tool▁call▁end｜ ><｜ tool▁calls▁end｜ >";

async fn streamed_text(text: &str, reason: &str) -> Result<llm::Response, Error> {
    streamed_on("deepseek-chat", text, reason, None).await
}

async fn streamed_on(
    model: &str,
    text: &str,
    reason: &str,
    choice: Option<llm::ToolChoice>,
) -> Result<llm::Response, Error> {
    let (send, language, mut request) = fixture();
    if model == "deepseek-chat" {
        Arc::make_mut(&mut request.model.route).id = "openai-compatible-chat".into();
    }
    request.model.id = model.into();
    request.tool_choice = choice;
    request.tools.push(llm::ToolDefinition {
        name: "execute".into(),
        description: "Run a local expression".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{"code":{"type":"string"}}}"#)
            .unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let split = text.find("▁calls").unwrap_or(text.len() / 2);
    let (left, right) = text.split_at(text.floor_char_boundary(split));
    for fragment in [left, right] {
        let frame = serde_json::json!({"choices":[{"index":0,"delta":{"content":fragment}}]});
        send.send(part(&frame.to_string())).await.unwrap();
    }
    if !reason.is_empty() {
        let frame = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
        send.send(part(&frame.to_string())).await.unwrap();
    }
    drop(send);
    let response = Executor::new(Executor::http_client().unwrap())
        .generate(&request)
        .await;
    let attempts = language.input.lock().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].model.as_str(), Some(model));
    assert_eq!(attempts[0].caller, request.caller);
    let body: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&attempts[0].body)).unwrap();
    assert_eq!(
        body["messages"],
        serde_json::json!([{"role":"user","content":"Hello"}])
    );
    assert_eq!(body["tools"][0]["function"]["name"], "execute");
    response
}

#[compio::test]
async fn literal_execute_arguments_and_result_are_text_not_a_call() {
    for text in [
        "Checking the files\nexecute {\"code\":\"return 42\"}\nresult: 42",
        "```json\n{\"code\":\"return 42\"}\n```",
        "The response is `execute {\"code\":\"return 42\"}`.",
    ] {
        let response = streamed_text(text, "stop").await.unwrap();
        assert_eq!(response.text().as_str(), Some(text));
        assert!(
            matches!(response.message.content.as_slice(), [llm::Part::Text(part)] if part.text.as_str() == Some(text))
        );
    }
}

#[compio::test]
async fn quoted_or_fenced_tool_control_sequences_round_trip_without_dispatch() {
    for text in [
        format!("```text\n{EXECUTE}\n```"),
        format!("`{EXECUTE}`"),
        format!("\"{EXECUTE}\""),
        format!("> {EXECUTE}"),
        format!("Here is an example: {EXECUTE}"),
        format!("Example:\n{EXECUTE}\nThis is text."),
        format!("~~~\n{}\n~~~", EXECUTE.replace("return 42\"}", "invalid")),
    ] {
        let response = streamed_text(&text, "stop").await.unwrap();
        assert_eq!(response.text().as_str(), Some(text.as_str()));
        assert!(!response.events.iter().any(|event| matches!(
            event,
            Event::ToolCall(_) | Event::ToolResult(_) | Event::ToolInputError { .. }
        )));
    }
}

#[compio::test]
async fn native_text_channels_never_promote_a_quoted_provider_dialect() {
    let response = streamed_on("gpt-6.3-astra", EXECUTE, "stop", None)
        .await
        .unwrap();
    assert_eq!(response.text().as_str(), Some(EXECUTE));
    assert!(
        response
            .message
            .content
            .iter()
            .all(|part| matches!(part, llm::Part::Text(_)))
    );
}

#[compio::test]
async fn undeclared_or_disabled_tool_controls_stay_in_the_text_channel() {
    for (text, choice) in [
        (EXECUTE.replace("execute", "unknown"), None),
        (EXECUTE.to_owned(), Some(llm::ToolChoice::None)),
    ] {
        let result = streamed_on("deepseek-chat", &text, "stop", choice)
            .await
            .unwrap();
        assert_eq!(result.text().as_str(), Some(text.as_str()));
        assert!(
            !result
                .events
                .iter()
                .any(|event| matches!(event, Event::ToolCall(_)))
        );
    }
}

#[compio::test]
async fn complete_standalone_tool_controls_only_dispatch_on_success() {
    let response = streamed_text(EXECUTE, "stop").await.unwrap();
    let calls: Vec<_> = response
        .events
        .iter()
        .filter_map(|event| match event {
            Event::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name.as_str(), Some("execute"));
    assert_eq!(
        calls[0].input,
        parse_json(r#"{"code":"return 42"}"#).unwrap()
    );
    assert!(response.text().is_empty());
    for reason in ["length", "content_filter"] {
        let response = streamed_text(EXECUTE, reason).await.unwrap();
        assert!(
            !response
                .events
                .iter()
                .any(|event| matches!(event, Event::ToolCall(_)))
        );
    }
    assert!(streamed_text(EXECUTE, "").await.is_err());
}

#[compio::test]
async fn admitted_inputs_keep_their_language_positions_among_history_and_context() {
    let (send, language, mut request) = fixture();
    request.messages[0].id = Some("old".into());
    request.current_input_ids = vec!["queued".into(), "new".into()];
    let mut queued = llm::Message::user("queued prompt");
    queued.id = Some("queued".into());
    let mut new = llm::Message::user("new prompt");
    new.id = Some("new".into());
    request.messages.extend([
        llm::Message::assistant(vec![llm::Part::Text("prior answer".into())]),
        queued,
        llm::Message::context("state one"),
        new,
        llm::Message::context("state two"),
    ]);
    send.send(part(
        r#"{"choices":[{"index":0,"delta":{"content":"received"},"finish_reason":"stop"}]}"#,
    ))
    .await
    .unwrap();
    drop(send);
    let response = Executor::new(Executor::http_client().unwrap())
        .generate(&request)
        .await
        .unwrap();
    assert_eq!(response.text().as_str(), Some("received"));
    let attempts = language.input.lock().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].current_user_inputs, [1, 3]);
    assert_eq!(attempts[0].caller, request.caller);
    assert_eq!(attempts[0].model, request.model.id);
    let body: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&attempts[0].body)).unwrap();
    assert_eq!(
        body["messages"],
        serde_json::json!([
            {"role":"user","content":"Hello"},
            {"role":"assistant","content":"prior answer"},
            {"role":"user","content":"queued prompt"},
            {"role":"user","content":"state one"},
            {"role":"user","content":"new prompt"},
            {"role":"user","content":"state two"},
        ])
    );
}
