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

/// No fixed model: the next Step resolves the agent's or the default model.
pub(crate) fn is_auto(app: &App) -> bool {
    match app.preferred_models.get(&app.id) {
        Some(model) => model.is_null(),
        None => {
            app.id.is_some()
                && app.transcript.info["id"].is_string()
                && app.transcript.info["model"].is_null()
        }
    }
}

pub(crate) fn model(app: &App) -> Option<Value> {
    model_ref(app).cloned()
}

pub(crate) fn model_ref(app: &App) -> Option<&Value> {
    if app.id.is_some() {
        match app.preferred_models.get(&app.id) {
            Some(pending) if !pending.is_null() => return Some(pending),
            Some(_) => {}
            None if field(&app.transcript.info["model"], "providerID").is_some() => {
                return Some(&app.transcript.info["model"]);
            }
            None => {}
        }
    }
    let preferred = app.preferred_models.get(&None).filter(|_| app.id.is_none());
    if let Some(model) = preferred.filter(|model| model["providerID"] == "antigravity") {
        return Some(model);
    }
    let configured = agent(app)
        .map(|agent| &agent["model"])
        .filter(|model| field(model, "providerID").is_some());
    [preferred, configured, app.catalog.default.as_ref()]
        .into_iter()
        .flatten()
        .find(|model| model.get("profile").is_some_and(Value::is_string) || valid(app, model))
}

pub(crate) fn is_ready(app: &App) -> bool {
    app.catalog.ready && agent(app).is_some() && unavailable(app).is_none()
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
        let label = match (field(&selected, "providerID"), field(&selected, "id")) {
            (Some(provider), Some(id)) => {
                format!(" ({})", crate::chrome::model_id_label(provider, id))
            }
            (None, Some(id)) => format!(" ({id})"),
            _ => String::new(),
        };
        return Some(format!(
            "The selected model or effort is unavailable in the current catalog{label}. Refresh the catalog or choose an available model and effort; draft retained."
        ));
    };
    if selected["providerID"] == "antigravity"
        && selected["variant"].is_null()
        && info["enabled"] != true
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
        None if info["enabled"] == false && !crate::model::is_antigravity(info) => {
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
    app.models.iter().find(|item| {
        field(item, "providerID") == field(model, "providerID")
            && field(item, "id") == field(model, "id")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::Selection, view};
    use serde_json::json;
    use ycoding_client::Location;

    fn specialty_app() -> App {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.agents = vec![json!({"id":"build","name":"Build","mode":"primary","hidden":false})];
        app.providers = vec![json!({"id":"openai","name":"OpenAI"})];
        app.models = vec![
            json!({"providerID":"openai","id":"gpt-6.2-sol","name":"GPT-6.2 Sol","enabled":true,"variants":[{"id":"high"}]}),
        ];
        app.catalog.settle(
            true,
            Some(json!({"providerID":"openai","id":"gpt-6.2-sol"})),
        );
        app
    }

    #[test]
    fn saved_specialty_session_model_renders_exact_pin_and_blocks_without_rerouting() {
        let mut app = specialty_app();
        let saved = json!({
            "providerID": "openai",
            "id": "gpt-6.2-sol-healthcare",
            "profile": "work",
            "variant": "high",
        });
        app.transcript.info = json!({
            "id": "ses_test",
            "agent": "build",
            "model": saved.clone(),
        });
        assert_eq!(model(&app), Some(saved.clone()));
        let message = unavailable(&app).unwrap();
        assert!(
            message
                .starts_with("The selected model or effort is unavailable in the current catalog")
        );
        assert!(message.contains("openai/gpt-6.2-sol-healthcare"));
        assert!(!is_ready(&app));
        assert!(!ready(&mut app));
        assert_eq!(app.transcript.info["model"], saved);
        assert!(app.preferred_models.is_empty());
        assert!(
            app.actions
                .toast
                .as_ref()
                .unwrap()
                .message
                .contains("openai/gpt-6.2-sol-healthcare")
        );

        let frame = view::frame(&app, (110, 50));
        let rendered = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains("OpenAI/Gpt 6.2 Sol Healthcare"),
            "header must display the saved specialty pin:\n{rendered}"
        );
        assert!(
            rendered.contains("openai/gpt-6.2-sol-healthcare"),
            "warning toast must name the unavailable model:\n{rendered}"
        );
    }

    #[test]
    fn pending_specialty_pin_missing_from_the_picker_blocks_without_rerouting() {
        let mut app = specialty_app();
        let pin = json!({"providerID":"openai","id":"gpt-6.2-sol-pro","profile":"team"});
        app.preferred_models.insert(app.id.clone(), pin.clone());
        assert_eq!(model(&app), Some(pin.clone()));
        let message = unavailable(&app).unwrap();
        assert!(message.contains("openai/gpt-6.2-sol-pro"));
        assert!(!is_ready(&app));
        assert!(!ready(&mut app));
        assert_eq!(app.preferred_models.get(&app.id), Some(&pin));
    }
}
