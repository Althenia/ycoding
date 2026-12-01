use crate::wire::field;
use serde_json::{Value, json};

pub(crate) enum Stage {
    List,
    Profile(Value),
    Variant(Value, Option<String>),
}

pub(crate) enum Pick {
    Model(Value),
    Profile(Value, Option<String>),
    Selection(Value),
}

pub(crate) fn advance(
    model: Value,
    profile: Option<String>,
    current: &Value,
    preference: Option<&crate::cycle::Preference>,
) -> Result<Value, Stage> {
    let next = Stage::Variant(model, profile);
    let choices = options(&[], &next, "", None, &[]);
    let Stage::Variant(model, profile) = &next else {
        unreachable!()
    };
    let mut target = json!({"providerID":model["providerID"],"modelID":model["id"]});
    if let Some(profile) = profile {
        target["profile"] = json!(profile);
    }
    let current_variant = (current["providerID"] == model["providerID"]
        && current["id"] == model["id"]
        && current["profile"].as_str() == profile.as_deref())
    .then(|| current["variant"].as_str())
    .flatten();
    let remembered = current_variant.or_else(|| {
        preference
            .and_then(|preference| preference.variant.get(&crate::cycle::key(&target)))
            .and_then(Value::as_str)
    });
    if let Some(variant) = remembered {
        for (_, choice) in &choices {
            if let Pick::Selection(value) = choice
                && value["variant"].as_str() == Some(variant)
            {
                return Ok(value.clone());
            }
        }
    }
    if choices.len() == 1
        && let Some((_, Pick::Selection(value))) = choices.into_iter().next()
    {
        return Ok(value);
    }
    Err(next)
}

pub(crate) fn options(
    models: &[Value],
    stage: &Stage,
    filter: &str,
    preference: Option<&crate::cycle::Preference>,
    providers: &[Value],
) -> Vec<(String, Pick)> {
    let mut rows = Vec::new();
    match stage {
        Stage::List => {
            let mut ordered = models
                .iter()
                .filter(|model| model["status"] != "deprecated")
                .collect::<Vec<_>>();
            ordered.sort_by_key(|model| {
                (
                    model["providerID"].as_str().unwrap_or_default(),
                    model["name"]
                        .as_str()
                        .or_else(|| model["id"].as_str())
                        .unwrap_or_default(),
                )
            });
            if filter.trim().is_empty()
                && let Some(preference) = preference
            {
                for (category, entries) in [
                    ("Favorites", &preference.favorite),
                    ("Recent", &preference.recent),
                ] {
                    for entry in entries {
                        let Some(index) = ordered.iter().position(|model| {
                            model["providerID"] == entry["providerID"]
                                && model["id"] == entry["modelID"]
                        }) else {
                            continue;
                        };
                        let model = ordered.remove(index);
                        if model["enabled"] != true
                            && !model["profiles"].as_array().is_some_and(|p| !p.is_empty())
                        {
                            continue;
                        }
                        let (Some(provider), Some(id)) =
                            (field(model, "providerID"), field(model, "id"))
                        else {
                            continue;
                        };
                        rows.push((
                            format!(
                                "{category} · {provider}/{}",
                                field(model, "name").unwrap_or(id)
                            ),
                            Pick::Model(model.clone()),
                        ));
                    }
                }
            }
            for model in ordered {
                if model["enabled"] != true
                    && !model["profiles"].as_array().is_some_and(|p| !p.is_empty())
                {
                    continue;
                }
                let (Some(provider), Some(id)) = (field(model, "providerID"), field(model, "id"))
                else {
                    continue;
                };
                let provider_name = providers
                    .iter()
                    .find(|item| field(item, "id") == Some(provider))
                    .and_then(|item| field(item, "name"))
                    .unwrap_or(provider);
                rows.push((
                    format!("{provider_name}/{}", field(model, "name").unwrap_or(id)),
                    Pick::Model(model.clone()),
                ));
            }
        }
        Stage::Profile(model) => {
            if model["enabled"] == true {
                rows.push((
                    "Provider default".into(),
                    Pick::Profile(model.clone(), None),
                ));
            }
            for p in model["profiles"].as_array().into_iter().flatten() {
                if let Some(name) = field(p, "name") {
                    rows.push((name.into(), Pick::Profile(model.clone(), Some(name.into()))));
                }
            }
        }
        Stage::Variant(model, profile) => {
            let mut choice = json!({"providerID":model["providerID"],"id":model["id"]});
            if let Some(profile) = profile {
                choice["profile"] = json!(profile);
            }
            rows.push(("Default".into(), Pick::Selection(choice.clone())));
            let variants = match profile {
                Some(name) => model["profiles"]
                    .as_array()
                    .and_then(|profiles| profiles.iter().find(|p| p["name"] == *name))
                    .and_then(|p| p["variants"].as_array()),
                None => model["variants"].as_array(),
            };
            for variant in variants.into_iter().flatten() {
                if let Some(id) = variant.as_str().or_else(|| field(variant, "id")) {
                    let mut value = choice.clone();
                    value["variant"] = json!(id);
                    rows.push((id.into(), Pick::Selection(value)));
                }
            }
        }
    }
    if filter.trim().is_empty() {
        return rows;
    }
    let fields = rows
        .iter()
        .map(|(label, _)| vec![label.as_str()])
        .collect::<Vec<_>>();
    let order = crate::fuzzy::rank(filter, &fields, |_, _, score| score);
    let mut rows = rows.into_iter().map(Some).collect::<Vec<_>>();
    order
        .into_iter()
        .filter_map(|index| rows[index].take())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_without_variants_does_not_offer_default_provider_variants() {
        let model =
            json!({"providerID":"p","id":"m","variants":["fast"],"profiles":[{"name":"team"}]});
        let stage = Stage::Variant(model, Some("team".into()));
        let rows = options(&[], &stage, "", None, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "Default");
    }

    #[test]
    fn model_search_matches_noncontiguous_characters() {
        let models =
            vec![json!({"providerID":"acme","id":"model-a","name":"Victor Canon","enabled":true})];
        let rows = options(&models, &Stage::List, "vcn", None, &[]);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].0.contains("Victor Canon"));
    }
}
