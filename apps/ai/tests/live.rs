use ycoding_ai::{
    live::{self, Config, Provider},
    provider_error::Reason,
};

#[compio::test]
async fn rejects_endpoint_overrides_and_header_injection_before_connecting() {
    for provider in [Provider::OpenAi, Provider::Gemini] {
        for (model, key) in [
            ("wss://127.0.0.1/", "fixture-key"),
            ("voice&other=1", "fixture-key"),
            ("voice#fragment", "fixture-key"),
            ("voice", "fixture-key\r\nx-extra: invalid"),
            ("voice", ""),
        ] {
            let config = Config {
                provider,
                model: model.into(),
                voice: "test".into(),
                api_key: key.into(),
                instructions: "public fixture instructions".into(),
            };
            let (_commands, rx) = async_channel::bounded(1);
            let (tx, events) = async_channel::bounded(1);
            let debug = format!("{config:?}");
            let error = live::run(config, rx, tx).await.unwrap_err();
            assert_eq!(error.reason, Reason::InvalidRequest);
            let diagnostic = format!("{debug} {error:?} {error}");
            assert!(!diagnostic.contains("fixture-key"));
            assert!(!diagnostic.contains("public fixture instructions"));
            assert!(events.is_empty());
        }
    }
}
