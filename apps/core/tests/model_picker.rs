use serde_json::json;
use ycoding_core::resources::{
    catalog::{AccountCatalog, Catalog, models_dev},
    credential::Service,
    picker,
};
use ycoding_schema::{model, parse_json, provider};
use ycoding_store::{Metadata, Options, Store, resources};

fn entry(id: &str, family: &str, modes: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let modes = modes
        .iter()
        .map(|(mode, body)| (mode.to_string(), json!({"provider": {"body": body}})))
        .collect::<serde_json::Map<_, _>>();
    json!({"id": id, "name": id, "family": family, "release_date": "2026-01-01", "attachment": false,
        "reasoning": true, "reasoning_options": [{"type": "effort", "values": ["low", "high"]}],
        "tool_call": true, "limit": {"context": 10000, "output": 1000}, "experimental": {"modes": modes}})
}

fn catalog() -> Catalog {
    let fast = json!({"service_tier": "priority"});
    let ultra = json!({"service_tier": "ultrafast"});
    let flex = json!({"service_tier": "flex"});
    let pro = json!({"reasoning": {"mode": "pro"}});
    let source = json!({
        "openai": {"id": "openai", "name": "OpenAI", "env": [], "npm": "@ai-sdk/openai", "models": {
            "sol": entry("gpt-6.2-sol", "gpt-sol", &[("fast", fast.clone()), ("ultrafast", ultra.clone()), ("pro", pro.clone()), ("flex", flex.clone())]),
            "sol-healthcare": entry("gpt-6.2-sol-healthcare", "gpt-sol", &[("fast", fast.clone())]),
            "astra": entry("gpt-6.2-astra", "gpt-astra", &[("fast", fast.clone())]),
            "terra": entry("gpt-6.1-terra", "gpt-terra", &[]),
            "five-pro": entry("gpt-5.5-pro", "gpt-pro", &[]),
            "five": entry("gpt-5.5", "gpt", &[("flex", flex.clone())]),
            "mini": entry("gpt-5.4-mini", "gpt-mini", &[]),
            "lookalike": entry("gpt-7-pro-flex-healthcare-preview", "gpt", &[])
        }},
        "other": {"id": "other", "name": "Other", "env": [], "npm": "@ai-sdk/openai-compatible", "models": {
            "base": entry("base", "base", &[("fast", fast.clone()), ("pro", pro)]),
            "tail": entry("tail-healthcare", "base", &[])
        }}
    });
    Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap())
}

fn ids(models: &[model::Info], provider: &str) -> Vec<String> {
    let mut ids = models
        .iter()
        .filter(|model| model.provider_id.0.as_str() == Some(provider))
        .map(|model| model.id.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

#[test]
fn openai_rows_are_standard_bases_with_only_supported_speed_siblings() {
    let catalog = catalog();
    let all = catalog.all(&[]);
    assert!(ids(&all, "openai").contains(&"gpt-6.2-sol-healthcare".to_owned()));
    let picked = picker::standard(all);
    assert_eq!(
        ids(&picked, "openai"),
        [
            "gpt-5.4-mini",
            "gpt-5.5",
            "gpt-6.1-terra",
            "gpt-6.2-astra",
            "gpt-6.2-astra-fast",
            "gpt-6.2-sol",
            "gpt-6.2-sol-fast",
            "gpt-6.2-sol-ultrafast",
            "gpt-7-pro-flex-healthcare-preview",
        ]
    );
}

#[test]
fn other_providers_keep_every_catalog_entry() {
    let catalog = catalog();
    let all = catalog.all(&[]);
    let before = ids(&all, "other");
    assert_eq!(before, ["base", "base-fast", "base-pro", "tail-healthcare"]);
    assert_eq!(ids(&picker::standard(all), "other"), before);
}

#[test]
fn speed_entries_without_a_listed_base_and_duplicates_are_dropped() {
    let catalog = catalog();
    let mut all = catalog.all(&[]);
    all.retain(|model| model.id.as_str() != Some("gpt-6.2-astra"));
    let duplicate = all
        .iter()
        .find(|model| model.id.as_str() == Some("gpt-6.2-sol"))
        .cloned()
        .unwrap();
    all.push(duplicate);
    let picked = ids(&picker::standard(all), "openai");
    assert!(!picked.contains(&"gpt-6.2-astra-fast".to_owned()));
    assert_eq!(picked.iter().filter(|id| *id == "gpt-6.2-sol").count(), 1);
}

#[test]
fn saved_specialty_selection_still_resolves_to_its_exact_model() {
    let catalog = catalog();
    let openai = provider::Id("openai".into());
    for id in [
        "gpt-6.2-sol-healthcare",
        "gpt-6.2-sol-pro",
        "gpt-6.2-sol-flex",
    ] {
        let resolved = catalog.get(&openai, &id.into(), None, &[]).unwrap();
        assert_eq!(resolved.id.as_str(), Some(id));
    }
}

async fn bundled(
    secrets: &[(&str, &str, &str)],
) -> (Catalog, Vec<ycoding_core::resources::credential::Info>) {
    let store = Store::disposable(
        Options::core(),
        ycoding_store::Catalog::new(1, resources::TABLES),
        Metadata::new([7; 16], 1),
    )
    .unwrap();
    let credentials = Service::new(store.client());
    for (id, label, secret) in secrets {
        credentials
            .create(
                (*id).into(),
                "openai".into(),
                Some((*label).into()),
                resources::Secret::new(parse_json(secret).unwrap()).unwrap(),
                1,
            )
            .await
            .unwrap();
    }
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "../../runtime/assets/models-dev.snapshot.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    AccountCatalog::new(Default::default(), Default::default())
        .unwrap()
        .seed(&mut catalog, &credentials)
        .unwrap();
    let saved = credentials.all().unwrap();
    credentials.shutdown().await.unwrap();
    (catalog, saved)
}

#[compio::test]
async fn bundled_catalog_picker_lists_no_specialty_service_or_duplicate_openai_rows() {
    let key = (
        "openai-key",
        "OpenAI key",
        r#"{"type":"key","key":"fixture"}"#,
    );
    let subscription = (
        "openai-subscription",
        "OpenAI subscription",
        r#"{"type":"oauth","methodID":"chatgpt-browser","access":"fixture","refresh":"fixture","expires":9007199254740000,"metadata":{"accountID":"fixture"}}"#,
    );
    for secrets in [&[key][..], &[subscription][..], &[key, subscription][..]] {
        let (catalog, saved) = bundled(secrets).await;
        let listed = ids(&catalog.available(&saved), "openai");
        assert!(listed.contains(&"gpt-6.2-sol-healthcare".to_owned()));
        let picked = ids(&picker::standard(catalog.available(&saved)), "openai");
        for id in [
            "gpt-6.2-sol",
            "gpt-6.2-sol-fast",
            "gpt-6.2-sol-ultrafast",
            "gpt-6.2-astra",
            "gpt-5.4",
        ] {
            assert_eq!(
                picked.iter().filter(|picked| *picked == id).count(),
                1,
                "{id}"
            );
        }
        assert!(
            picked.iter().all(|id| !id.ends_with("-healthcare")
                && !id.ends_with("-pro")
                && !id.ends_with("-flex")
                && !id.starts_with("text-embedding-")
                && !id.starts_with("gpt-image-")),
            "{picked:?}"
        );
        let mut unique = picked.clone();
        unique.dedup();
        assert_eq!(unique, picked);
    }
}

#[compio::test]
async fn unset_default_skips_specialty_entries_and_configured_default_is_kept() {
    let key = ("k", "K", r#"{"type":"key","key":"fixture"}"#);
    let (mut catalog, saved) = bundled(&[key]).await;
    let implicit = catalog.default_model(&saved).unwrap();
    assert!(!implicit.id.as_str().unwrap().ends_with("-healthcare"));
    assert!(picker::implicit_default(&implicit));
    let specialty = model::Ref {
        id: "gpt-6.2-sol-healthcare".into(),
        provider_id: provider::Id("openai".into()),
        variant: None,
        profile: None,
    };
    catalog.set_default(Some(specialty.clone()));
    assert_eq!(catalog.default_selection(&saved), Some(specialty.clone()));
    assert_eq!(
        catalog.default_model(&saved).unwrap().id.as_str(),
        Some("gpt-6.2-sol-healthcare")
    );
}

#[test]
fn speed_is_typed_from_the_derived_entry_body_and_never_from_the_id() {
    let catalog = catalog();
    let all = catalog.all(&[]);
    let speed = |id: &str| {
        all.iter()
            .find(|model| model.id.as_str() == Some(id))
            .and_then(picker::speed)
    };
    let fast = speed("gpt-6.2-sol-fast").unwrap();
    assert_eq!(
        (fast.base.as_str(), fast.tier),
        ("gpt-6.2-sol", picker::Tier::Fast)
    );
    assert_eq!(
        speed("gpt-6.2-sol-ultrafast").unwrap().tier,
        picker::Tier::Ultrafast
    );
    assert!(speed("gpt-6.2-sol").is_none());
    assert!(speed("gpt-6.2-sol-flex").is_none());
    assert!(speed("gpt-7-pro-flex-healthcare-preview").is_none());
}

#[test]
fn astra_63_picker_exposes_only_standard_and_fast() {
    let fast = json!({"service_tier":"fast"});
    let source = json!({"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{
        "astra": entry("gpt-6.3-astra", "gpt-astra", &[("fast", fast.clone()), ("ultrafast", json!({"service_tier":"ultrafast"})), ("pro", json!({"reasoning":{"mode":"pro"}}))]),
        "astra-healthcare": entry("gpt-6.3-astra-healthcare", "gpt-astra", &[("fast",fast)]),
        "terra-healthcare": entry("gpt-6.1-terra-healthcare", "gpt-terra", &[]),
        "luna-healthcare": entry("gpt-6-luna-healthcare", "gpt-luna", &[])
    }}});
    let catalog =
        Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
    let picked = picker::standard(catalog.all(&[]));
    assert_eq!(
        ids(&picked, "openai"),
        ["gpt-6.3-astra", "gpt-6.3-astra-fast"]
    );
    let fast = picked
        .iter()
        .find(|m| m.id.as_str() == Some("gpt-6.3-astra-fast"))
        .unwrap();
    assert_eq!(picker::speed(fast).unwrap().tier, picker::Tier::Fast);
    assert!(!picker::implicit_default(fast));
}
