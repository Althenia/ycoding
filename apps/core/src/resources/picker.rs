use std::collections::BTreeSet;
use ycoding_schema::{JsonValue, model};

const OPENAI: &str = "openai";
const SPECIALTY_FAMILIES: [&str; 4] = ["gpt-pro", "o-pro", "gpt-image", "text-embedding"];
const HEALTHCARE: [&str; 7] = [
    "gpt-6-luna-healthcare",
    "gpt-6.1-terra-healthcare",
    "gpt-6.3-astra-healthcare",
    "gpt-6-astra-healthcare",
    "gpt-6.1-sol-healthcare",
    "gpt-6.2-astra-healthcare",
    "gpt-6.2-sol-healthcare",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Fast,
    Ultrafast,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Speed {
    pub base: String,
    pub tier: Tier,
}

enum Kind {
    Excluded,
    Speed,
    Standard,
}

fn string(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn body<'a>(model: &'a model::Info, key: &str) -> Option<&'a JsonValue> {
    model.body.as_ref()?.0.get(&key.into())
}

/// Typed speed of a catalog entry derived from a base model: the base model's
/// own ID and the service tier its provider body requests.
pub fn speed(model: &model::Info) -> Option<Speed> {
    if model.id == model.model_id {
        return None;
    }
    let tier = match (
        body(model, "service_tier").and_then(string),
        body(model, "speed").and_then(string),
    ) {
        (Some("priority" | "fast"), _) | (None, Some("fast")) => Tier::Fast,
        (Some("ultrafast"), _) => Tier::Ultrafast,
        _ => return None,
    };
    Some(Speed {
        base: model.model_id.as_str()?.to_owned(),
        tier,
    })
}

fn kind(model: &model::Info) -> Kind {
    let tier = body(model, "service_tier").and_then(string);
    let pro = matches!(
        body(model, "reasoning"),
        Some(JsonValue::Object(reasoning)) if reasoning.get(&"mode".into()).and_then(string) == Some("pro")
    );
    let unsupported_ultrafast = tier == Some("ultrafast")
        && model.model_id.as_str().is_some_and(|id| {
            ycoding_ai::effort::gpt6(id) && !ycoding_ai::effort::supports_ultrafast(id)
        });
    if pro || tier == Some("flex") || unsupported_ultrafast {
        return Kind::Excluded;
    }
    if speed(model).is_some() {
        return Kind::Speed;
    }
    let specialty = model
        .family
        .as_ref()
        .and_then(|family| family.as_str())
        .is_some_and(|family| SPECIALTY_FAMILIES.contains(&family))
        || model.id.as_str().is_some_and(|id| HEALTHCARE.contains(&id));
    if specialty {
        return Kind::Excluded;
    }
    Kind::Standard
}

/// Reduces a provider-ordered available model list to the OpenAI picker rows:
/// standard base models and the exact Fast or Ultrafast catalog entries derived
/// from a listed base. Other providers pass through unchanged.
pub fn standard(models: Vec<model::Info>) -> Vec<model::Info> {
    let bases = models
        .iter()
        .filter(|model| model.provider_id.0.as_str() == Some(OPENAI))
        .filter(|model| matches!(kind(model), Kind::Standard))
        .filter_map(|model| model.id.as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    models
        .into_iter()
        .filter(|model| {
            if model.provider_id.0.as_str() != Some(OPENAI) {
                return true;
            }
            let keep = match kind(model) {
                Kind::Excluded => false,
                Kind::Standard => true,
                Kind::Speed => model
                    .model_id
                    .as_str()
                    .is_some_and(|base| bases.contains(base)),
            };
            keep && model
                .id
                .as_str()
                .is_some_and(|id| seen.insert(id.to_owned()))
        })
        .collect()
}

/// Whether an entry may become the implicit default when none is configured:
/// every non-OpenAI entry, and OpenAI standard base models only.
pub fn implicit_default(model: &model::Info) -> bool {
    model.provider_id.0.as_str() != Some(OPENAI) || matches!(kind(model), Kind::Standard)
}
