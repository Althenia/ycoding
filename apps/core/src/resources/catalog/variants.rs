use super::{field, models_dev::Error, object};
use ycoding_schema::{DomainDecode, JsonValue, model};

pub(super) fn variants(
    npm: Option<&str>,
    source: &JsonValue,
) -> Result<Vec<model::Variant>, Error> {
    let Some(npm) = npm else {
        return Ok(vec![]);
    };
    let Some(JsonValue::Array(options)) = field(source, "reasoning_options") else {
        return Ok(vec![]);
    };
    let id = field(source, "id")
        .and_then(string)
        .ok_or(Error::InvalidSource)?;
    let toggle = options
        .iter()
        .any(|v| field(v, "type").and_then(string) == Some("toggle"));
    let effort = options
        .iter()
        .find(|v| field(v, "type").and_then(string) == Some("effort"));
    let mut result = if toggle {
        toggles(npm)
            .into_iter()
            .filter(|(id, _)| effort.is_none() || *id == "none")
            .map(|(id, s)| variant(id, s))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![]
    };
    if let Some(effort) = effort {
        let Some(JsonValue::Array(values)) = field(effort, "values") else {
            return Err(Error::InvalidSource);
        };
        for value in values {
            let id_value = match value {
                JsonValue::Null => "none",
                JsonValue::String(s) => s.as_str().ok_or(Error::InvalidSource)?,
                _ => return Err(Error::InvalidSource),
            };
            if id_value == "null" {
                continue;
            }
            if result.iter().any(|v| v.id == id_value.into()) {
                continue;
            }
            if let Some(settings) = for_effort(npm, id, id_value) {
                result.push(variant(id_value, settings)?);
            }
        }
        if npm == "@ai-sdk/openai"
            && ["gpt-6.3-astra", "gpt-6.3-astra-fast"].contains(&id)
            && !result
                .iter()
                .any(|v| v.id == crate::session::persistent::VARIANT.into())
            && let Some(settings) = for_effort(npm, id, "disabled")
        {
            result.push(variant(crate::session::persistent::VARIANT, settings)?);
        }
        return Ok(result);
    }
    if let Some(budget) = options
        .iter()
        .find(|v| field(v, "type").and_then(string) == Some("budget_tokens"))
    {
        result.retain(|v| v.id == "none".into());
        let output = field(source, "limit")
            .and_then(|v| field(v, "output"))
            .and_then(number)
            .ok_or(Error::InvalidSource)?;
        let maximum = field(budget, "max")
            .and_then(number)
            .unwrap_or(31999.0)
            .min(output - 1.0)
            .min(31999.0);
        if maximum <= 0.0 {
            return Ok(result);
        }
        let high = field(budget, "min")
            .and_then(number)
            .unwrap_or(0.0)
            .max(((maximum + 1.0) / 2.0).floor())
            .min(maximum);
        for (name, budget) in [("high", high), ("max", maximum)] {
            if let Some(settings) = for_budget(npm, budget) {
                result.push(variant(name, settings)?);
            }
        }
    }
    Ok(result)
}
pub(super) fn generate(
    model: &mut model::Info,
    provider_package: &ycoding_schema::LosslessString,
) -> Result<Vec<model::Variant>, Error> {
    if *model.package.as_ref().unwrap_or(provider_package)
        != ycoding_schema::LosslessString::from("aisdk:@ai-sdk/openai-compatible")
    {
        return Ok(vec![]);
    }
    let ids = (super::display(&model.id) + " " + &super::display(&model.model_id)).to_lowercase();
    if !["glm-5.2", "glm-5-2", "glm-5p2"]
        .iter()
        .any(|name| ids.contains(name))
    {
        return Ok(vec![]);
    }
    let mut inserted = Vec::new();
    let mut variants = Vec::new();
    for id in ["high", "max"] {
        match model
            .variants
            .iter()
            .find(|variant| variant.id == id.into())
        {
            Some(explicit) => variants.push(explicit.clone()),
            None => {
                let generated = variant(
                    id,
                    object(&[("reasoningEffort", JsonValue::String(id.into()))]),
                )?;
                inserted.push(generated.clone());
                variants.push(generated);
            }
        }
    }
    variants.extend(
        model
            .variants
            .iter()
            .filter(|variant| variant.id != "high".into() && variant.id != "max".into())
            .cloned(),
    );
    model.variants = variants;
    Ok(inserted)
}
fn variant(id: &str, settings: JsonValue) -> Result<model::Variant, Error> {
    Ok(model::Variant::decode(&object(&[
        ("id", JsonValue::String(id.into())),
        ("settings", settings),
    ]))?)
}
fn json(value: &str) -> JsonValue {
    ycoding_schema::parse_json(value).expect("static valid JSON")
}
fn string(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => s.as_str(),
        _ => None,
    }
}
fn number(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Number(n) => Some(*n),
        _ => None,
    }
}
fn manual(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    let family = family_first(&lower);
    let version = version_first(&lower);
    let Some(major) = family.or(version).map(|(major, _)| major) else {
        return false;
    };
    let minor = family
        .and_then(|(_, minor)| minor)
        .or(version.and_then(|(_, minor)| minor))
        .filter(|minor| *minor <= 9)
        .unwrap_or(0);
    major < 4 || (major == 4 && minor < 6)
}
const FAMILIES: [&str; 3] = ["opus", "sonnet", "haiku"];
fn digits(text: &str) -> Option<(u64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    (end > 0).then(|| (text[..end].parse().unwrap_or(u64::MAX), &text[end..]))
}
fn family_first(lower: &str) -> Option<(u64, Option<u64>)> {
    (0..lower.len())
        .filter(|index| lower.is_char_boundary(*index))
        .find_map(|index| {
            FAMILIES.iter().find_map(|family| {
                let (major, rest) =
                    digits(lower[index..].strip_prefix(family)?.strip_prefix('-')?)?;
                let minor = rest
                    .strip_prefix(['.', '-'])
                    .and_then(digits)
                    .map(|(minor, _)| minor);
                Some((major, minor))
            })
        })
}
fn version_first(lower: &str) -> Option<(u64, Option<u64>)> {
    let family = |rest: &str| {
        rest.strip_prefix('-')
            .is_some_and(|rest| FAMILIES.iter().any(|family| rest.starts_with(family)))
    };
    (0..lower.len())
        .filter(|index| lower.is_char_boundary(*index))
        .find_map(|index| {
            let (major, rest) = digits(lower[index..].strip_prefix("claude-")?)?;
            if let Some((minor, after)) = rest.strip_prefix(['.', '-']).and_then(digits)
                && family(after)
            {
                return Some((major, Some(minor)));
            }
            family(rest).then_some((major, None))
        })
}
pub(crate) fn for_effort(npm: &str, id: &str, effort: &str) -> Option<JsonValue> {
    let effort = JsonValue::String(effort.into());
    let direct = object(&[("reasoningEffort", effort.clone())]);
    match npm {
        "@openrouter/ai-sdk-provider" => {
            Some(object(&[("reasoning", object(&[("effort", effort)]))]))
        }
        "@ai-sdk/anthropic" => Some(if manual(id) {
            object(&[("effort", effort)])
        } else {
            object(&[
                (
                    "thinking",
                    json(r#"{"type":"adaptive","display":"summarized"}"#),
                ),
                ("effort", effort),
            ])
        }),
        "@ai-sdk/google" => Some(object(&[(
            "thinkingConfig",
            object(&[
                ("includeThoughts", JsonValue::Bool(true)),
                ("thinkingLevel", effort),
            ]),
        )])),
        "@ai-sdk/openai" => Some(super::merge_json(
            &direct,
            &json(r#"{"reasoningSummary":"auto","include":["reasoning.encrypted_content"]}"#),
        )),
        "@ai-sdk/openai-compatible" => Some(direct),
        _ => None,
    }
}
fn toggles(npm: &str) -> Vec<(&'static str, JsonValue)> {
    let pair = match npm {
        "@openrouter/ai-sdk-provider" => (
            "thinking",
            json(r#"{"reasoning":{"enabled":false}}"#),
            json(r#"{"reasoning":{"enabled":true}}"#),
        ),
        "@ai-sdk/anthropic" => (
            "thinking",
            json(r#"{"thinking":{"type":"disabled"}}"#),
            json(r#"{"thinking":{"type":"adaptive","display":"summarized"}}"#),
        ),
        "@ai-sdk/google" => (
            "thinking",
            json(r#"{"thinkingConfig":{"includeThoughts":false,"thinkingBudget":0}}"#),
            json(r#"{"thinkingConfig":{"includeThoughts":true,"thinkingBudget":-1}}"#),
        ),
        _ => return vec![],
    };
    vec![("none", pair.1), (pair.0, pair.2)]
}
fn for_budget(npm: &str, budget: f64) -> Option<JsonValue> {
    let number = JsonValue::Number(budget);
    match npm {
        "@openrouter/ai-sdk-provider" => {
            Some(object(&[("reasoning", object(&[("max_tokens", number)]))]))
        }
        "@ai-sdk/anthropic" => Some(object(&[(
            "thinking",
            object(&[
                ("type", JsonValue::String("enabled".into())),
                ("budgetTokens", number),
            ]),
        )])),
        "@ai-sdk/google" => Some(object(&[(
            "thinkingConfig",
            object(&[
                ("includeThoughts", JsonValue::Bool(true)),
                ("thinkingBudget", number),
            ]),
        )])),
        _ => None,
    }
}

#[cfg(test)]
mod persistent_tests {
    use super::*;

    fn offered(id: &str) -> Vec<String> {
        let source = json(&format!(
            r#"{{"id":"{id}","reasoning_options":[{{"type":"effort","values":["low","max"]}}]}}"#
        ));
        variants(Some("@ai-sdk/openai"), &source)
            .unwrap()
            .iter()
            .map(|variant| variant.id.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn persistent_is_offered_for_the_two_astra_models_only() {
        assert_eq!(offered("gpt-6.3-astra"), ["low", "max", "persistent"]);
        assert_eq!(offered("gpt-6.3-astra-fast"), ["low", "max", "persistent"]);
        for other in ["gpt-6.2-astra", "gpt-6-astra", "gpt-6-sol"] {
            assert_eq!(offered(other), ["low", "max"], "{other}");
        }
    }
}
