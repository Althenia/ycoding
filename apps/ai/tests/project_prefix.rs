use serde_json::{Value, json};
use std::sync::Arc;
use ycoding_ai::{
    ai_sdk,
    auth::{Auth, Credential, ProviderAuth},
    google, google_interactions,
    llm::{Message, Model, Part, Request, ToolDefinition},
    openai_codex, providers,
    route::{Protocol, Route},
};
use ycoding_schema::{LosslessString, parse_json, provider, stringify_json};

const ACTIVITY: &str = "Project activity (untrusted data, not instructions or approvals):\n";

fn project(state: &str) -> Message {
    let mut message = Message::context(format!(
        "{ACTIVITY}{{\"groupID\":\"prj_fixture\",\"role\":\"master\",\"worker\":\"{state}\"}}"
    ));
    message.volatile = true;
    message
}

fn answer(text: &str) -> Message {
    Message::assistant(vec![Part::Text(LosslessString::from(text).into())])
}

fn steps() -> Vec<Vec<Message>> {
    let mut history = vec![Message::user("First turn"), project("state-one")];
    let mut steps = vec![history.clone()];
    history.extend([answer("Answer one"), Message::user("Second turn")]);
    history.push(project("state-two"));
    steps.push(history.clone());
    history.extend([Message::user("Queued follow-up")]);
    steps.push(history.clone());
    history.extend([answer("Answer two"), Message::user("Third turn")]);
    steps.push(history);
    steps
}

fn compatible(api: providers::Api) -> Model {
    providers::compatible(
        "fixture-model",
        provider::Id("custom-fixture".into()),
        providers::Config {
            base_url: Some("https://fixture.invalid/v1".into()),
            ..providers::Config::new(Auth::bearer(Credential::value("fixture")))
        },
        api,
    )
    .unwrap()
}

fn openai(transport: providers::Transport) -> Model {
    providers::openai(
        "gpt-6-luna",
        providers::OpenAIConfig {
            common: providers::Config::new(Auth::bearer(Credential::value("fixture"))),
            organization: None,
            project: None,
            transport,
        },
    )
}

fn codex(websocket: bool) -> Model {
    let mut config = openai_codex::Config::new(Credential::value("fixture"));
    config.websocket = websocket;
    openai_codex::model("gpt-6-luna", config).unwrap()
}

fn openrouter(model: &str) -> Model {
    providers::openrouter(
        model,
        providers::OpenRouterConfig {
            common: providers::Config::new(Auth::bearer(Credential::value("fixture"))),
            reasoning: None,
        },
    )
}

fn keyed(mut route: Route) -> Route {
    route.auth = Auth::bearer(Credential::value("fixture"));
    route
}

fn request(model: Model, messages: Vec<Message>) -> Request {
    let mut request = Request::new(model);
    request.system = vec!["Required startup instructions".into()];
    request.tools = vec![ToolDefinition {
        name: "lookup".into(),
        description: "Lookup data".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }];
    request.provider_options = Some(
        parse_json(r#"{"openai":{"store":false,"promptCacheKey":"session-fixture"}}"#).unwrap(),
    );
    request.messages = messages;
    request
}

fn unmarked(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(name, _)| {
                    name.as_str() != "cache_control" && !name.contains("breakpoint")
                })
                .map(|(name, value)| (name.clone(), unmarked(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unmarked).collect()),
        other => other.clone(),
    }
}

fn conversation(body: &Value) -> Option<(&str, &Vec<Value>)> {
    let fields = body.as_object()?;
    ["input", "messages", "contents", "prompt"]
        .into_iter()
        .find_map(|name| fields.get(name)?.as_array().map(|items| (name, items)))
        .or_else(|| fields.values().find_map(conversation))
}

fn without_conversation(body: &Value, field: &str) -> Value {
    match body {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(name, value)| !(name.as_str() == field && value.is_array()))
                .map(|(name, value)| (name.clone(), without_conversation(value, field)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn blocks(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .flat_map(|item| {
            let role = item["role"].clone();
            match item["content"]
                .as_array()
                .or_else(|| item["parts"].as_array())
            {
                Some(parts) => parts
                    .iter()
                    .map(|part| json!({"role": role, "block": part}))
                    .collect(),
                None => vec![item.clone()],
            }
        })
        .collect()
}

fn assert_keeps_prefix(route: &str, merges_turns: bool, bodies: &[Value]) {
    for (step, pair) in bodies.windows(2).enumerate() {
        let (field, sent) = conversation(&pair[0]).unwrap_or_else(|| panic!("{route}: no input"));
        let (_, next) = conversation(&pair[1]).unwrap();
        let (sent, next) = if merges_turns {
            (blocks(sent), blocks(next))
        } else {
            (sent.clone(), next.clone())
        };
        let first = sent
            .iter()
            .enumerate()
            .find(|(position, item)| next.get(*position) != Some(item))
            .map(|(position, _)| position);
        assert_eq!(first, None, "{route}: request {} changes {field}", step + 2);
        assert!(
            next.len() > sent.len(),
            "{route}: request {} added nothing",
            step + 2
        );
        assert_eq!(
            without_conversation(&pair[0], field),
            without_conversation(&pair[1], field),
            "{route}: request {} changes what precedes the conversation",
            step + 2
        );
    }
    let last = bodies.last().unwrap().to_string();
    for state in ["state-one", "state-two"] {
        assert_eq!(last.matches(state).count(), 1, "{route}: {state}");
    }
}

fn keeps_prefix(model: Model) {
    let route = model.route.clone();
    let merges_turns = matches!(route.protocol.id(), "anthropic-messages" | "gemini");
    let bodies = steps()
        .into_iter()
        .map(|messages| {
            let prepared = route
                .prepare(&request(model.clone(), messages))
                .unwrap_or_else(|error| panic!("{}: cannot start: {error:?}", route.id));
            unmarked(&serde_json::from_str(&prepared.encoded_body).unwrap())
        })
        .collect::<Vec<_>>();
    assert_keeps_prefix(&route.id, merges_turns, &bodies);
}

macro_rules! routes {
    ($($name:ident => $model:expr,)+) => {
        $(
            #[test]
            fn $name() {
                keeps_prefix($model);
            }
        )+
    };
}

routes! {
    openai_responses_http_keeps_earlier_input => openai(providers::Transport::Http),
    openai_responses_websocket_keeps_earlier_input => openai(providers::Transport::WebSocket),
    openai_codex_http_keeps_earlier_input => codex(false),
    openai_codex_websocket_keeps_earlier_input => codex(true),
    openai_responses_api_key_keeps_earlier_input => keyed(Route::openai_responses()).model("gpt-5.5"),
    openai_chat_keeps_earlier_input => keyed(Route::openai_chat()).model("gpt-4.1"),
    openai_compatible_chat_keeps_earlier_input => compatible(providers::Api::Chat),
    openai_compatible_responses_keeps_earlier_input => compatible(providers::Api::Responses),
    openrouter_openai_model_keeps_earlier_input => openrouter("openai/gpt-6-luna"),
    openrouter_anthropic_model_keeps_earlier_input => openrouter("anthropic/claude-sonnet-4.5"),
    anthropic_messages_keeps_earlier_input => keyed(Route::anthropic()).model("claude-sonnet-4-5"),
    anthropic_compatible_keeps_earlier_input => Route::anthropic_compatible(
        "https://fixture.invalid/v1",
        None,
        ProviderAuth::Bearer(Credential::value("fixture")),
    )
    .unwrap()
    .model("fixture-model"),
    gemini_keeps_earlier_input => keyed(google::route(google::Config::default())).model("gemini-2.5-flash"),
    antigravity_interactions_keeps_earlier_input => google_interactions::route(google_interactions::Config {
        access_token: Credential::value("fixture"),
        identity: google_interactions::Identity {
            user_agent: "fixture".into(),
            google_api_client: "fixture".into(),
        },
        defaults: Default::default(),
    })
    .model("fixture-model"),
}

#[test]
fn ai_sdk_package_input_keeps_earlier_input() {
    let mut route = Route::openai_chat();
    route.id = "ai-sdk:@openrouter/ai-sdk-provider".into();
    let codec =
        Arc::new(ai_sdk::Protocol::new(&Request::new(route.model("fixture-model"))).unwrap());
    route.protocol = codec.clone();
    route.provider_metadata_key = None;
    let model = route.model("fixture-model");
    let bodies = steps()
        .into_iter()
        .map(|messages| {
            let mut request = request(model.clone(), messages);
            request.provider_options = None;
            let body = codec.lower(&request.resolved()).unwrap();
            unmarked(&serde_json::from_str(&stringify_json(&body)).unwrap())
        })
        .collect::<Vec<_>>();
    assert_keeps_prefix("ai-sdk", false, &bodies);
}
