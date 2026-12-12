use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use std::time::Duration;
use ycoding_ai::{
    auth::{Auth, Credential},
    cache::Policy,
    llm::{Message, Request},
    providers::{self, Api, Config, OpenAIConfig, OpenRouterConfig, Transport},
    route::Executor,
};
use ycoding_schema::{parse_json, provider, stringify_json};

fn config() -> Config {
    Config::new(Auth::bearer(Credential::value("fixture-key")))
}
fn prepare(model: ycoding_ai::llm::Model) -> ycoding_ai::route::Prepared {
    let mut request = Request::new(model);
    request.messages = vec![Message::user("hello")];
    request.model.route.prepare(&request).unwrap()
}

#[test]
fn native_openai_and_compatible_defaults_are_distinct() {
    for transport in [Transport::Http, Transport::WebSocket] {
        let prepared = prepare(providers::openai(
            "gpt-5.6",
            OpenAIConfig {
                common: config(),
                organization: Some("fixture-org".into()),
                project: Some("fixture-project".into()),
                transport,
            },
        ));
        let body = stringify_json(&prepared.body);
        assert!(body.contains(r#""store":true"#));
        assert!(body.contains("reasoning.encrypted_content"));
        assert!(body.contains(r#""context":"all_turns""#));
        assert!(body.contains("context_management"));
        assert!(body.contains(r#""verbosity":"low""#));
        assert_eq!(prepared.headers["openai-organization"], "fixture-org");
        assert_eq!(prepared.headers["openai-project"], "fixture-project");
        assert_eq!(prepared.headers["authorization"], "Bearer fixture-key");
    }
    let mut common = config();
    common.base_url = Some("https://fixture.invalid/v1/".into());
    common.defaults.provider_options = Some(
        parse_json(
            r#"{"openai":{"promptCacheOptions":{"mode":"explicit"},"promptCacheRetention":"24h"}}"#,
        )
        .unwrap(),
    );
    for api in [Api::Chat, Api::Responses] {
        let model = providers::compatible(
            "gpt-5.6",
            provider::Id("fixture".into()),
            common.clone(),
            api,
        )
        .unwrap();
        assert_eq!(model.provider.0.as_str(), Some("fixture"));
        let prepared = prepare(model);
        let body = stringify_json(&prepared.body);
        assert!(!body.contains("prompt_cache_options"));
        assert!(!body.contains("prompt_cache_retention"));
        assert!(!body.contains("context_management"));
        assert!(!body.contains("prompt_cache_breakpoint"));
    }
}

#[test]
fn openrouter_is_stateless_and_coordinates_cache_and_reasoning() {
    let mut common = config();
    common.defaults.provider_options=Some(parse_json(r#"{"openai":{"promptCacheOptions":{"mode":"implicit","ttl":"30m"}},"openrouter":{"reasoning":{"summary":"detailed"},"usage":true,"prompt_cache_key":"key","session_id":"session"}}"#).unwrap());
    let model = providers::openrouter(
        "openai/gpt-5.6",
        OpenRouterConfig {
            common: common.clone(),
            reasoning: Some(parse_json(r#"{"effort":"high"}"#).unwrap()),
        },
    );
    let mut request = Request::new(model);
    request.messages = vec![Message::user("fixed")];
    let body = stringify_json(&request.model.route.prepare(&request).unwrap().body);
    assert!(!body.contains("\"store\""));
    assert!(!body.contains("previous_response_id"));
    assert!(!body.contains("prompt_cache_options"));
    assert!(body.contains("reasoning.encrypted_content"));
    assert!(body.contains(r#""effort":"high""#));
    assert!(body.contains(r#""summary":"detailed""#));
    assert!(body.contains("\"session_id\":\"session\""));
    let mut suffix = Message::user("volatile");
    suffix.volatile = true;
    request.messages.push(suffix);
    let body = stringify_json(&request.model.route.prepare(&request).unwrap().body);
    assert!(body.contains(r#""prompt_cache_options":{"mode":"explicit","ttl":"30m"}"#));
    request.provider_options = Some(parse_json(r#"{"openai":{"store":true}}"#).unwrap());
    assert!(request.model.route.prepare(&request).is_err());
    request.provider_options =
        Some(parse_json(r#"{"openai":{"previous_response_id":"resp"}}"#).unwrap());
    assert!(request.model.route.prepare(&request).is_err());
    let model = providers::openrouter(
        "~anthropic/claude-sonnet-4.6",
        OpenRouterConfig {
            common,
            reasoning: None,
        },
    );
    let mut request = Request::new(model);
    request.cache = Policy::Explicit {
        tools: true,
        system: true,
        messages: None,
        ttl_seconds: Some(3600.0),
    };
    let body = stringify_json(&request.model.route.prepare(&request).unwrap().body);
    assert!(body.contains(r#""cache_control":{"type":"ephemeral","ttl":"1h"}"#));
}

#[compio::test]
async fn compatible_usage_opt_out_preserves_observed_usage() {
    const TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\ndata: [DONE]\n\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = compio::runtime::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let request = loop {
            let BufResult(res, chunk) = socket.read(Vec::with_capacity(2048)).await;
            let count = res.unwrap();
            assert_ne!(count, 0);
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                let length = String::from_utf8_lossy(&bytes[..end])
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|value| value.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break String::from_utf8(bytes).unwrap();
                }
            }
        };
        let headers = format!(
            "HTTP/1.1 200 Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            TEXT.len()
        );
        socket.write_all(headers).await.0.unwrap();
        for chunk in TEXT.as_bytes().chunks(7) {
            socket.write_all(chunk.to_vec()).await.0.unwrap();
        }
        request
    });
    let mut common = config();
    common.base_url = Some(base);
    let model = providers::compatible(
        "custom-model",
        provider::Id("custom".into()),
        common,
        Api::Chat,
    )
    .unwrap();
    let mut request = Request::new(model);
    request.messages = vec![Message::user("hello")];
    request.generation.max_tokens = Some(32.0);
    request.provider_options =
        Some(parse_json(r#"{"openai-compatible":{"includeUsage":false}}"#).unwrap());
    let response = compio::time::timeout(
        Duration::from_secs(5),
        Executor::new(Executor::http_client().unwrap()).generate(&request),
    )
    .await
    .unwrap()
    .unwrap();
    let raw = task.await.unwrap();
    let body: serde_json::Value =
        serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(body.get("stream_options").is_none());
    assert_eq!(response.usage.unwrap().output_tokens, Some(2.0));
}
