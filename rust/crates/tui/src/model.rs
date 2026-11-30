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

pub(crate) fn options(models: &[Value], stage: &Stage, filter: &str) -> Vec<(String, Pick)> {
    let mut rows = Vec::new();
    match stage {
        Stage::List => {
            for model in models {
                if model["enabled"] != true
                    && !model["profiles"].as_array().is_some_and(|p| !p.is_empty())
                {
                    continue;
                }
                let (Some(provider), Some(id)) = (field(model, "providerID"), field(model, "id"))
                else {
                    continue;
                };
                rows.push((
                    format!("{provider}/{}", field(model, "name").unwrap_or(id)),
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
            let selected = profile.as_ref().and_then(|name| {
                model["profiles"]
                    .as_array()?
                    .iter()
                    .find(|p| p["name"] == *name)
            });
            let variants = selected
                .and_then(|p| p["variants"].as_array())
                .or_else(|| model["variants"].as_array());
            for variant in variants.into_iter().flatten() {
                if let Some(id) = variant.as_str().or_else(|| field(variant, "id")) {
                    let mut value = choice.clone();
                    value["variant"] = json!(id);
                    rows.push((id.into(), Pick::Selection(value)));
                }
            }
        }
    }
    let query = filter.to_lowercase();
    rows.retain(|(label, _)| label.to_lowercase().contains(&query));
    rows
}
