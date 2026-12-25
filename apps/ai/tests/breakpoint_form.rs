use serde_json::Value;
use ycoding_ai::{
    auth::{Auth, Credential},
    cache::{MessageStrategy, Policy},
    llm::{Message, Part, Request, Role, ToolCall, ToolResult, ToolResultValue},
    providers,
    route::Route,
};
use ycoding_schema::parse_json;

fn options(mode: &str) -> ycoding_schema::JsonValue {
    parse_json(&format!(
        r#"{{"openai":{{"promptCacheOptions":{{"mode":"{mode}","ttl":"30m"}}}}}}"#
    ))
    .unwrap()
}

fn on(mut route: Route, endpoint: Option<&str>, model: &str) -> Request {
    if let Some(endpoint) = endpoint {
        route.endpoint.base_url = endpoint.into();
    }
    Request::new(route.model(model))
}

fn bounded_routes() -> Vec<(&'static str, &'static str, Request)> {
    let custom = Some("https://gateway.invalid/v1");
    vec![
        (
            "openai-responses on a custom endpoint",
            "input",
            on(Route::openai_responses(), custom, "gpt-5.6"),
        ),
        (
            "openai-responses-websocket on a custom endpoint",
            "input",
            on(Route::openai_responses_websocket(), custom, "gpt-6-luna"),
        ),
        (
            "openrouter-responses",
            "input",
            Request::new(providers::openrouter(
                "openai/gpt-6-luna",
                providers::OpenRouterConfig {
                    common: providers::Config::new(Auth::bearer(Credential::value("fixture"))),
                    reasoning: None,
                },
            )),
        ),
        (
            "openai-chat on the public endpoint",
            "messages",
            on(Route::openai_chat(), None, "gpt-5.6"),
        ),
        (
            "openai-chat on a custom endpoint",
            "messages",
            on(Route::openai_chat(), custom, "gpt-5.6"),
        ),
    ]
}

fn call(id: &str) -> Part {
    Part::ToolCall(ToolCall {
        id: id.into(),
        name: "lookup".into(),
        input: parse_json("{}").unwrap(),
        provider_executed: None,
        provider_metadata: None,
    })
}

fn answer(id: &str) -> Message {
    Message::new(
        Role::Tool,
        vec![Part::ToolResult(ToolResult {
            id: id.into(),
            name: "lookup".into(),
            result: ToolResultValue::Text(parse_json(&format!(r#""result of {id}""#)).unwrap()),
            cache: None,
            provider_executed: None,
            provider_metadata: None,
            output: None,
        })],
    )
}

fn step(history: &mut Vec<Message>, number: usize) {
    let first = format!("call_{number}");
    if number.is_multiple_of(7) {
        let second = format!("call_{number}_parallel");
        history.push(Message::assistant(vec![call(&first), call(&second)]));
        history.push(answer(&first));
        history.push(answer(&second));
    } else {
        history.push(Message::assistant(vec![call(&first)]));
        history.push(answer(&first));
    }
    if number.is_multiple_of(11) {
        history.push(Message::assistant(vec![Part::Text("done".into())]));
        history.push(Message::user(format!("continue {number}")));
    }
}

fn lowered(request: &Request) -> Value {
    serde_json::from_str(&request.model.route.prepare(request).unwrap().encoded_body).unwrap()
}

fn without_marks(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| key.as_str() != "prompt_cache_breakpoint")
                .map(|(key, value)| (key.clone(), without_marks(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_marks).collect()),
        other => other.clone(),
    }
}

fn prompt(mut request: Request, mode: &str) -> Request {
    request.provider_options = Some(options(mode));
    request.system = vec!["fixed".into()];
    request.messages = vec![Message::user("start")];
    request.cache = Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(MessageStrategy::Tail(50)),
        ttl_seconds: None,
    };
    request
}

#[test]
fn a_long_tool_session_never_changes_an_item_already_sent_when_marks_leave_the_window() {
    for mode in ["explicit", "implicit"] {
        for (name, field, request) in bounded_routes() {
            let mut request = prompt(request, mode);
            let mut previous: Vec<Value> = Vec::new();
            for number in 1..=160 {
                step(&mut request.messages, number);
                let body = lowered(&request);
                let items = body[field].as_array().unwrap().clone();
                for (position, sent) in previous.iter().enumerate() {
                    assert_eq!(
                        &without_marks(&items[position]),
                        sent,
                        "{name}, {mode}, step {number}, item {position}"
                    );
                }
                let marks = body.to_string().matches("prompt_cache_breakpoint").count();
                assert!(
                    (1..=50).contains(&marks),
                    "{name}, {mode}, step {number}: {marks} marks"
                );
                previous = items.iter().map(without_marks).collect();
            }
        }
    }
}

#[test]
fn a_request_without_explicit_cache_options_or_an_older_model_keeps_plain_text_results() {
    let custom = Some("https://gateway.invalid/v1");
    let older = prompt(on(Route::openai_responses(), custom, "gpt-5.5"), "explicit");
    let mut unmarked = on(Route::openai_responses(), custom, "gpt-5.6");
    unmarked.messages = vec![Message::user("start")];
    for mut request in [older, unmarked] {
        step(&mut request.messages, 1);
        let body = lowered(&request);
        let output = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .unwrap();
        assert_eq!(output["output"], "result of call_1", "{body}");
    }
}
