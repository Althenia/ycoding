#[path = "support/catalog.rs"]
mod fixture;
use fixture::{Fixture, secret, store};
use std::collections::BTreeMap;
use ycoding_core::resources::{
    auth::Preparation,
    catalog::{AccountCatalog, Catalog, models_dev},
    model::Resolver,
};
use ycoding_schema::{DomainDecode, model, parse_json, provider};

#[compio::test]
async fn unexpired_device_and_key_credentials_are_prepared_without_refresh() {
    let (store, credentials) = store();
    let device = credentials
        .create(
            "openai-id".into(),
            "openai".into(),
            None,
            secret(
                r#"{"type":"oauth","methodID":"chatgpt-headless","access":"fixture-access","refresh":"fixture-refresh","expires":9007199254740991}"#,
            ),
            0,
        )
        .await
        .unwrap();
    let device = Preparation::default()
        .prepare_value(&credentials, device, 100, None)
        .await
        .unwrap();
    assert!(
        matches!(device.domain().unwrap(), ycoding_schema::credential::Value::OAuth(value) if value.access.as_str() == Some("fixture-access"))
    );
    let kept = credentials
        .create(
            "openrouter-id".into(),
            "openrouter".into(),
            None,
            secret(r#"{"type":"key","key":"fixture-key"}"#),
            1,
        )
        .await
        .unwrap();
    let prepared = Preparation::default()
        .prepare_value(&credentials, kept, 100, None)
        .await
        .unwrap();
    assert!(
        matches!(prepared.domain().unwrap(), ycoding_schema::credential::Value::Key(value) if value.key.as_str() == Some("fixture-key"))
    );
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[test]
fn external_records_retain_normalized_variants() {
    for (package, expected) in [
        (
            "@ai-sdk/google",
            r#"{"thinkingConfig":{"includeThoughts":true,"thinkingLevel":"high"}}"#,
        ),
        ("@ai-sdk/openai-compatible", r#"{"reasoningEffort":"high"}"#),
    ] {
        let mut source: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/model-catalog/models-dev-reasoning.json"
        ))
        .unwrap();
        source["openai"]["id"] = "external".into();
        source["openai"]["npm"] = package.into();
        source["openai"]["models"]["gpt-reasoning"]["id"] = "deepseek-mini".into();
        let snapshot = models_dev::normalize(&parse_json(&source.to_string()).unwrap())
            .unwrap()
            .into_iter()
            .find(|snapshot| snapshot.info.id.0 == "external".into())
            .unwrap();
        let mut catalog = Catalog::default();
        catalog
            .providers
            .push(ycoding_core::resources::catalog::ProviderRecord {
                provider: snapshot.info,
                models: snapshot.models,
                environment: snapshot.environment,
            });
        let model = catalog
            .get(
                &provider::Id("external".into()),
                &"deepseek-mini".into(),
                None,
                &[],
            )
            .unwrap();
        assert_eq!(
            model
                .variants
                .iter()
                .find(|variant| variant.id == "high".into())
                .unwrap()
                .settings
                .as_ref()
                .unwrap()
                .0,
            provider::Settings::decode(&parse_json(expected).unwrap())
                .unwrap()
                .0
        );
    }
}

#[compio::test]
async fn configured_models_discovery_is_retained_and_uses_prepared_selected_credentials() {
    let fixture = Fixture::new(vec![
        (
            200,
            r#"{"object":"list","data":[{"id":"local-model"}]}"#.into(),
        ),
        (
            200,
            r#"{"object":"list","data":[{"id":"local-model"}]}"#.into(),
        ),
    ])
    .await;
    let (store, credentials) = store();
    let documents = vec![parse_json(&serde_json::json!({"providers":{"local":{"package":"aisdk:@ai-sdk/openai-compatible","catalog":{"source":"openai-models"},"settings":{"baseURL":fixture.base,"apiKey":"local-key"}}}}).to_string()).unwrap()];
    let mut accounts = AccountCatalog::new(Preparation::default(), BTreeMap::new()).unwrap();
    for now in [100, 101, 60101] {
        let composition = Catalog::compose_with_accounts(
            Vec::new(),
            &documents,
            &credentials,
            &mut accounts,
            now,
            false,
        )
        .await
        .unwrap();
        assert!(composition.diagnostics.is_empty());
        let selection = model::Ref::decode(
            &parse_json(r#"{"providerID":"local","id":"local-model"}"#).unwrap(),
        )
        .unwrap();
        assert!(
            Resolver::new(composition.catalog)
                .resolve(&selection, &[], None)
                .is_ok()
        );
    }
    assert_eq!(fixture.finish().await.len(), 2);
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn configured_openai_discovery_uses_the_endpoint_without_a_snapshot() {
    let fixture = Fixture::new(vec![
        (
            200,
            r#"{"object":"list","data":[{"id":"local-model"}]}"#.into(),
        ),
        (
            200,
            r#"{"object":"list","data":[{"id":"local-model"}]}"#.into(),
        ),
    ])
    .await;
    let (store, credentials) = store();
    let documents = vec![parse_json(&serde_json::json!({"providers":{"openai":{"package":"aisdk:@ai-sdk/openai-compatible","catalog":{"source":"openai-models"},"settings":{"baseURL":fixture.base,"apiKey":"local-key"}}}}).to_string()).unwrap()];
    let mut accounts = AccountCatalog::new(Preparation::default(), BTreeMap::new()).unwrap();
    for now in [100, 101, 60101] {
        let composition = Catalog::compose_with_accounts(
            Vec::new(),
            &documents,
            &credentials,
            &mut accounts,
            now,
            false,
        )
        .await
        .unwrap();
        assert!(composition.diagnostics.is_empty());
        let selection = model::Ref::decode(
            &parse_json(r#"{"providerID":"openai","id":"local-model"}"#).unwrap(),
        )
        .unwrap();
        assert!(
            Resolver::new(composition.catalog)
                .resolve(&selection, &[], None)
                .is_ok()
        );
    }
    assert_eq!(fixture.finish().await.len(), 2);
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn saved_antigravity_oauth_cannot_replace_acp_or_add_credential_models() {
    let provider = ycoding_schema::provider::Id("antigravity".into());
    let (store, credentials) = store();
    let documents = vec![parse_json(r#"{"providers":{"antigravity":{"route":"oauth"}}}"#).unwrap()];
    let mut accounts = AccountCatalog::new(Preparation::default(), BTreeMap::new()).unwrap();
    let mut compose = async |now| {
        Catalog::compose_with_accounts(
            Vec::new(),
            &documents,
            &credentials,
            &mut accounts,
            now,
            false,
        )
        .await
        .unwrap()
        .catalog
    };
    assert!(compose(100).await.provider(&provider).is_none());
    let oauth = credentials
        .create(
            "antigravity-id".into(),
            "antigravity".into(),
            None,
            secret(
                r#"{"type":"oauth","methodID":"google","access":"fixture-access","refresh":"fixture-refresh","expires":9007199254740991}"#,
            ),
            0,
        )
        .await
        .unwrap();
    let catalog = compose(200).await;
    assert!(catalog.provider(&provider).is_none());
    assert!(
        !catalog
            .integrations()
            .iter()
            .any(|entry| entry.provider_id == provider)
    );
    credentials.remove(oauth.id().clone(), 300).await.unwrap();
    assert!(compose(400).await.provider(&provider).is_none());
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}
