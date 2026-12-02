use crate::{
    actions::{Variant, toast},
    session::App,
    wire::field,
};
use serde_json::Value;

const ATTENTION: &str = "Model selection needs attention";

#[derive(Default)]
pub(crate) struct Catalog {
    pub ready: bool,
    pub default: Option<Value>,
}

impl Catalog {
    pub fn settle(&mut self, loaded: bool, default: Option<Value>) {
        if !loaded {
            return;
        }
        self.ready = true;
        self.default = default.filter(|selection| field(selection, "providerID").is_some());
    }
}

pub(crate) fn agent(app: &App) -> Option<&Value> {
    if app.id.is_some() {
        let id = app
            .preferred_agents
            .get(&app.id)
            .map(String::as_str)
            .or_else(|| field(&app.transcript.info, "agent"));
        return match id {
            Some(id) => app
                .agents
                .iter()
                .find(|agent| field(agent, "id") == Some(id)),
            None => app.selectable_agents().first().copied(),
        };
    }
    let selectable = app.selectable_agents();
    app.preferred_agents
        .get(&None)
        .and_then(|id| {
            selectable
                .iter()
                .find(|agent| field(agent, "id") == Some(id.as_str()))
        })
        .or_else(|| selectable.first())
        .copied()
}

pub(crate) fn model(app: &App) -> Option<Value> {
    if app.id.is_some() {
        if let Some(pending) = app.preferred_models.get(&app.id) {
            return Some(pending.clone());
        }
        let saved = &app.transcript.info["model"];
        if field(saved, "providerID").is_some() {
            return Some(saved.clone());
        }
    }
    let preferred = app.preferred_models.get(&None).filter(|_| app.id.is_none());
    if let Some(model) = preferred.filter(|model| model["providerID"] == "antigravity") {
        return Some(model.clone());
    }
    let configured = agent(app)
        .map(|agent| &agent["model"])
        .filter(|model| field(model, "providerID").is_some());
    [preferred, configured, app.catalog.default.as_ref()]
        .into_iter()
        .flatten()
        .find(|model| model.get("profile").is_some_and(Value::is_string) || valid(app, model))
        .cloned()
}

pub(crate) fn ready(app: &mut App) -> bool {
    if !app.catalog.ready {
        toast(
            app,
            Variant::Warning,
            Some(ATTENTION),
            "The agent and model catalog is not available yet. Refresh models and providers or retry; draft retained.",
            5000,
        );
        return false;
    }
    if agent(app).is_none() {
        if app.id.is_none() {
            toast(
                app,
                Variant::Warning,
                None,
                "Connect a provider to send prompts",
                3000,
            );
            return false;
        }
        let name = field(&app.transcript.info, "agent")
            .unwrap_or("selection")
            .to_owned();
        toast(
            app,
            Variant::Warning,
            Some("Agent selection needs attention"),
            format!(
                "Agent {name} is unavailable in this Session's Location; choose an available agent; draft retained."
            ),
            5000,
        );
        return false;
    }
    let Some(message) = unavailable(app) else {
        return true;
    };
    toast(app, Variant::Warning, Some(ATTENTION), message, 5000);
    false
}

fn unavailable(app: &App) -> Option<String> {
    let fallback = "The selected model or effort is unavailable in the current catalog. Refresh the catalog or choose an available model and effort; draft retained.";
    let Some(selected) = model(app) else {
        return Some(fallback.into());
    };
    let Some(info) = info(app, &selected) else {
        return Some(fallback.into());
    };
    if selected["providerID"] == "antigravity"
        && selected["variant"].is_null()
        && info["slug"].is_null()
    {
        return Some(
            "Select an available Antigravity variant before sending; draft retained.".into(),
        );
    }
    let name = field(info, "name")
        .or_else(|| field(&selected, "id"))
        .unwrap_or_default();
    let profile = field(&selected, "profile");
    let profiles = info["profiles"].as_array().into_iter().flatten();
    let variants = match profile {
        Some(profile) => {
            let Some(found) = profiles
                .clone()
                .find(|item| field(item, "name") == Some(profile))
            else {
                return Some(format!(
                    "Profile {profile} is unavailable for {name}. Choose another profile or Use provider default; draft retained."
                ));
            };
            found["variants"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
        }
        None if info["enabled"] == false => {
            return Some(format!(
                "Model {name} is unavailable for the provider default; choose an available profile or model; draft retained."
            ));
        }
        None => info["variants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|variant| field(variant, "id"))
            .collect(),
    };
    field(&selected, "variant")
        .filter(|variant| !variants.contains(variant))
        .map(|_| fallback.into())
}

fn valid(app: &App, model: &Value) -> bool {
    info(app, model).is_some_and(|info| info["enabled"] == true)
}

fn info<'a>(app: &'a App, model: &Value) -> Option<&'a Value> {
    if model["providerID"] == "antigravity" {
        let id = field(model, "id")?;
        return app
            .services
            .antigravity_models
            .iter()
            .find(|item| field(item, "id") == Some(id));
    }
    app.models.iter().find(|item| {
        field(item, "providerID") == field(model, "providerID")
            && field(item, "id") == field(model, "id")
    })
}
