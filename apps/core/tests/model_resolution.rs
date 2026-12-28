use ycoding_core::resources::{
    catalog::{Catalog, models_dev},
    model::{Error, Resolver},
};
use ycoding_schema::{DomainDecode, model, parse_json, provider};

fn catalog(doc: &str) -> Catalog {
    let mut result = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "fixtures/model-catalog/models-dev-reasoning.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    result.configure(&[parse_json(doc).unwrap()]).unwrap();
    result
}
fn selection(id: &str, variant: Option<&str>) -> model::Ref {
    model::Ref {
        provider_id: provider::Id("openai".into()),
        id: id.into(),
        variant: variant.map(Into::into),
        profile: None,
    }
}

#[test]
fn location_specific_resolution_and_variant_errors() {
    let first = Resolver::new(catalog(
        r#"{"providers":{"openai":{"settings":{"apiKey":"fixture","baseURL":"http://127.0.0.1:1/first"}}}}"#,
    ));
    let second = Resolver::new(catalog(
        r#"{"providers":{"openai":{"settings":{"apiKey":"fixture","baseURL":"http://127.0.0.1:1/second"}}}}"#,
    ));
    let resolved = first
        .resolve(&selection("gpt-reasoning", Some("high")), &[], None)
        .unwrap();
    assert_eq!(
        resolved.info.settings.unwrap().0.get(&"baseURL".into()),
        Some(&parse_json(r#""http://127.0.0.1:1/first""#).unwrap())
    );
    let other = second
        .resolve(&selection("gpt-reasoning", None), &[], None)
        .unwrap();
    assert_eq!(
        other.info.settings.unwrap().0.get(&"baseURL".into()),
        Some(&parse_json(r#""http://127.0.0.1:1/second""#).unwrap())
    );
    assert_eq!(
        first
            .resolve(&selection("missing", None), &[], None)
            .unwrap_err(),
        Error::ModelUnavailable
    );
    assert_eq!(
        first
            .resolve(&selection("gpt-reasoning", Some("missing")), &[], None)
            .unwrap_err(),
        Error::VariantUnavailable
    );
}

#[test]
fn configured_default_and_disabled_provider_do_not_execute() {
    let mut catalog = catalog(
        r#"{"model":{"providerID":"openai","model":"gpt-reasoning","variant":"high"},"providers":{"openai":{"settings":{"apiKey":"fixture"}}}}"#,
    );
    assert_eq!(
        catalog.default_selection(&[]).unwrap(),
        selection("gpt-reasoning", Some("high"))
    );
    catalog.set_disabled(&provider::Id("openai".into()), true);
    assert!(catalog.default_selection(&[]).is_none());
    assert_eq!(
        Resolver::new(catalog)
            .resolve(&selection("gpt-reasoning", None), &[], None)
            .unwrap_err(),
        Error::ModelUnavailable
    );
    assert!(
        model::Ref::decode(&parse_json(r#"{"providerID":1,"id":"invalid"}"#).unwrap()).is_err()
    );
}

#[test]
fn openai_scope_overrides_are_api_only() {
    use ycoding_ai::llm::Request;
    use ycoding_core::resources::model::from_catalog_model;
    let source = catalog(
        r#"{"providers":{"openai":{"settings":{"organization":"org-fixture","project":"default-fixture"},"headers":{"openai-PROJECT":"override-fixture","x-test":"retained"}}}}"#,
    );
    let info = source
        .get(
            &provider::Id("openai".into()),
            &"gpt-reasoning".into(),
            None,
            &[],
        )
        .unwrap();
    let oauth = ycoding_schema::credential::Value::decode(&parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"fixture-access","refresh":"fixture-refresh","expires":9007199254740000,"metadata":{"accountID":"fixture-account"}}"#).unwrap()).unwrap();
    let key = ycoding_schema::credential::Value::decode(
        &parse_json(r#"{"type":"key","key":"fixture-key"}"#).unwrap(),
    )
    .unwrap();
    for credential in [&key, &oauth] {
        let model = from_catalog_model(&info, Some(credential)).unwrap();
        let wire = model.route.prepare(&Request::new(model.clone())).unwrap();
        assert_eq!(wire.headers["x-test"], "retained");
        if model.route.id == "openai-responses" {
            assert_eq!(wire.headers["openai-organization"], "org-fixture");
            assert_eq!(wire.headers["openai-project"], "override-fixture");
        } else {
            assert_eq!(model.route.id, "openai-codex-responses");
            assert!(!wire.headers.contains_key("openai-organization"));
            assert!(!wire.headers.contains_key("openai-project"));
            assert_eq!(wire.headers["chatgpt-account-id"], "fixture-account");
        }
    }
}

#[test]
fn response_defaults_do_not_supply_a_boundary_for_an_explicit_request_id() {
    use serde_json::json;
    use ycoding_ai::llm::{Message, Request};
    use ycoding_core::resources::model::from_catalog_model;
    for (package, transport, route) in [
        (
            "@ycoding-ai/ai/providers/openai",
            "http",
            "openai-responses",
        ),
        (
            "@ycoding-ai/ai/providers/openai/responses",
            "websocket",
            "openai-responses-websocket",
        ),
        ("aisdk:@ai-sdk/openai", "http", "openai-responses"),
        (
            "@ycoding-ai/ai/providers/openai-compatible/responses",
            "http",
            "openai-compatible-responses",
        ),
    ] {
        let options = json!({"continuationInputStart": 999, "textVerbosity": "high"});
        let mut settings = if package.starts_with("aisdk:") {
            options
        } else {
            json!({"providerOptions": {"openai": options}})
        };
        settings["apiKey"] = json!("fixture");
        settings["baseURL"] = json!("http://127.0.0.1:1/v1");
        settings["transport"] = json!(transport);
        let doc = json!({"providers":{"openai": {
            "package": package, "settings": settings,
            "models": {"gpt-reasoning": {"package": package}}
        }}});
        let resolved = Resolver::new(catalog(&doc.to_string()))
            .resolve(&selection("gpt-reasoning", None), &[], None)
            .unwrap();
        let model = from_catalog_model(&resolved.info, None).unwrap();
        assert_eq!(model.route.id, route);
        let mut request = Request::new(model);
        request.messages = vec![Message::user("first item"), Message::user("second item")];
        for (start, first) in [(None, true), (Some(1), false)] {
            let mut controls = json!({"store":true,"previousResponseId":"resp_valid"});
            if let Some(start) = start {
                controls["continuationInputStart"] = json!(start);
            }
            request.provider_options =
                Some(parse_json(&json!({"openai":controls}).to_string()).unwrap());
            let wire = request.model.route.prepare(&request).unwrap();
            let body: serde_json::Value = serde_json::from_str(&wire.encoded_body).unwrap();
            assert_eq!(body["previous_response_id"], "resp_valid", "{route}");
            assert_eq!(body["text"]["verbosity"], "high", "{route}");
            let input = body["input"].to_string();
            assert_eq!(input.contains("first item"), first, "{route}: {input}");
            assert_eq!(input.matches("second item").count(), 1, "{route}: {input}");
        }
    }
}
