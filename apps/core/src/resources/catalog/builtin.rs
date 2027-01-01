use super::{Catalog, ProviderRecord, field, models_dev, object, set};
use std::collections::BTreeMap;
use ycoding_schema::{DomainDecode, DomainEncode, JsonObject, provider};

impl Catalog {
    pub fn transform_providers(
        &mut self,
        environment: &BTreeMap<String, String>,
    ) -> Result<(), models_dev::Error> {
        for record in &mut self.providers {
            transform_record(record, environment)?;
        }
        for account in &mut self.accounts {
            let Some(provider) = self
                .providers
                .iter()
                .find(|record| record.provider.id == account.provider)
            else {
                continue;
            };
            for model in &mut account.models {
                if model.package.as_ref().and_then(|package| package.as_str())
                    == Some(crate::resources::auth::claude::sdk::PACKAGE)
                {
                    continue;
                }
                let mut record = ProviderRecord {
                    provider: provider.provider.clone(),
                    models: vec![model.clone()],
                    environment: provider.environment.clone(),
                };
                if let Some(package) = &model.package {
                    record.provider.package = package.clone();
                }
                record.provider.overlays.settings = model.settings.clone();
                record.provider.overlays.headers = model.headers.clone();
                record.provider.overlays.body = model.body.clone();
                transform_record(&mut record, environment)?;
                model.package = Some(record.provider.package);
                model.settings = record.provider.overlays.settings;
                model.headers = record.provider.overlays.headers;
                model.enabled = record.models[0].enabled;
            }
        }
        Ok(())
    }
}
fn transform_record(
    record: &mut ProviderRecord,
    environment: &BTreeMap<String, String>,
) -> Result<(), models_dev::Error> {
    let package = record
        .provider
        .package
        .as_str()
        .unwrap_or("")
        .strip_prefix("aisdk:")
        .unwrap_or(record.provider.package.as_str().unwrap_or(""))
        .to_owned();
    if package == crate::resources::auth::claude::sdk::PACKAGE {
        return Ok(());
    }
    let mut settings = record
        .provider
        .overlays
        .settings
        .as_ref()
        .map(DomainEncode::encode)
        .unwrap_or_else(|| object(&[]));
    let mut headers = record.provider.overlays.headers.clone().unwrap_or_default();
    if package == "@ai-sdk/openai" {
        for model in &mut record.models {
            if model.id == "gpt-5-chat-latest".into() {
                model.enabled = false;
            }
        }
    }
    if package == "@ai-sdk/anthropic" {
        let existing = headers
            .iter()
            .find(|(name, _)| {
                name.as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case("anthropic-beta"))
            })
            .and_then(|(_, value)| models_dev::text(value))
            .unwrap_or("");
        let betas = ycoding_ai::claude_code::merge_betas(existing.split(',').chain([
            "interleaved-thinking-2025-05-14",
            "fine-grained-tool-streaming-2025-05-14",
        ]))
        .join(",");
        put(&mut headers, "anthropic-beta", &betas, true);
    }
    if package == "@openrouter/ai-sdk-provider" {
        put(
            &mut headers,
            "HTTP-Referer",
            "https://github.com/Althenia/ycoding",
            false,
        );
        put(&mut headers, "X-OpenRouter-Title", "YCoding", false);
        put(&mut headers, "X-OpenRouter-Categories", "cli-agent", false);
        put(&mut headers, "X-Title", "YCoding", true);
        record.provider.package = "@ycoding-ai/ai/providers/openrouter".into();
        for model in &mut record.models {
            model.package = Some(record.provider.package.clone());
            if model.id == "gpt-5-chat-latest".into() || model.id == "openai/gpt-5-chat".into() {
                model.enabled = false;
            }
        }
    }
    record.provider.overlays.settings = Some(provider::Settings::decode(&settings)?);
    if !headers.is_empty() {
        record.provider.overlays.headers = Some(headers);
    }
    if field(&settings, "apiKey")
        .and_then(models_dev::text)
        .is_none()
        && let Some(key) = record
            .environment
            .iter()
            .find_map(|name| name.as_str().and_then(|name| environment.get(name)))
    {
        set(&mut settings, "apiKey", key.encode());
        record.provider.overlays.settings = Some(provider::Settings::decode(&settings)?);
    }
    Ok(())
}
pub(super) fn grok() -> ProviderRecord {
    let id = ycoding_schema::provider::Id(crate::resources::auth::grok::INTEGRATION.into());
    ProviderRecord {
        provider: ycoding_schema::provider::Info {
            id: id.clone(),
            name: "Grok".into(),
            package: ycoding_ai::grok::PACKAGE.into(),
            integration_id: Some(
                ycoding_schema::integration::Id::new(id.0).expect("integration ID"),
            ),
            disabled: None,
            overlays: ycoding_schema::provider::Overlays {
                settings: None,
                headers: None,
                body: None,
            },
        },
        models: Vec::new(),
        environment: Vec::new(),
    }
}
pub(super) fn antigravity() -> Result<ProviderRecord, models_dev::Error> {
    let id = ycoding_schema::provider::Id("antigravity".into());
    let mut models = Vec::new();
    for (model_id, name, variants) in [
        (
            "gemini-4-hydrogen",
            "Gemini 4 Hydrogen",
            &["low", "medium", "high", "xhigh"][..],
        ),
        (
            "gemini-4-neon",
            "Gemini 4 Neon",
            &["low", "medium", "high", "xhigh"][..],
        ),
        (
            "gemini-4-carbon",
            "Gemini 4 Carbon",
            &["low", "medium", "high"][..],
        ),
        (
            "gemini-3.5-flash-lite",
            "Gemini 3.5 Flash-Lite",
            &["minimal", "low", "medium", "high"][..],
        ),
    ] {
        let mut model = super::empty_model(id.clone(), model_id.into())?;
        model.name = name.into();
        model.model_id = model_id.into();
        model.package = Some(ycoding_ai::google_interactions::PACKAGE.into());
        model.limit.context = ycoding_schema::schema::Int::new(1_048_576).expect("positive limit");
        model.limit.output = ycoding_schema::schema::Int::new(65_536).expect("positive limit");
        model.capabilities.tools = true;
        model
            .capabilities
            .input
            .extend(["text".into(), "image".into()]);
        model.capabilities.output.push("text".into());
        model.variants = variants
            .iter()
            .map(|variant| {
                Ok(ycoding_schema::model::Variant {
                    id: (*variant).into(),
                    settings: Some(ycoding_schema::provider::Settings::decode(&object(&[(
                        "thinkingLevel",
                        (*variant).encode(),
                    )]))?),
                    headers: None,
                    body: None,
                })
            })
            .collect::<Result<_, models_dev::Error>>()?;
        models.push(model);
    }
    Ok(ProviderRecord {
        provider: ycoding_schema::provider::Info {
            id: id.clone(),
            name: "Antigravity".into(),
            package: ycoding_ai::google_interactions::PACKAGE.into(),
            integration_id: Some(
                ycoding_schema::integration::Id::new(id.0).expect("integration ID"),
            ),
            disabled: None,
            overlays: ycoding_schema::provider::Overlays {
                settings: None,
                headers: None,
                body: None,
            },
        },
        models,
        environment: Vec::new(),
    })
}

fn put(headers: &mut JsonObject, name: &str, value: &str, force: bool) {
    let present = headers.iter().any(|(key, _)| {
        key.as_str()
            .is_some_and(|key| key.eq_ignore_ascii_case(name))
    });
    if !force && present {
        return;
    }
    if present {
        let mut kept = JsonObject::new();
        for (key, value) in headers.iter().filter(|(key, _)| {
            key.as_str()
                .is_none_or(|key| !key.eq_ignore_ascii_case(name))
        }) {
            kept.insert(key.clone(), value.clone());
        }
        *headers = kept;
    }
    headers.insert(name.into(), value.encode());
}
