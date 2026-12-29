use crate::{
    actions::{Variant, toast},
    session::App,
    wire::field,
};
use serde_json::{Map, Value, json};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Preference {
    pub recent: Vec<Value>,
    pub favorite: Vec<Value>,
    pub variant: Map<String, Value>,
    pub file: Option<PathBuf>,
}

fn path() -> Option<PathBuf> {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(state.join("ycoding").join("model.json"));
    }
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())?;
    Some(home.join(".ycoding").join("state").join("model.json"))
}

fn models(value: &Value) -> Vec<Value> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let provider = field(item, "providerID")?;
            let model = field(item, "modelID")?;
            let mut entry = json!({"providerID": provider, "modelID": model});
            match item.get("profile") {
                None => {}
                Some(Value::String(profile)) if !profile.is_empty() => {
                    entry["profile"] = json!(profile)
                }
                Some(_) => return None,
            }
            Some(entry)
        })
        .collect()
}

pub(crate) fn decode(root: &Value, file: Option<PathBuf>) -> Preference {
    let variant = root["variant"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, value)| {
            !key.is_empty() && value.as_str().is_some_and(|value| !value.is_empty())
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Preference {
        recent: models(&root["recent"]),
        favorite: models(&root["favorite"]),
        variant,
        file,
    }
}

fn read(path: &std::path::Path) -> Value {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

pub(crate) fn load() -> Preference {
    let file = path();
    let root = file.as_deref().map_or_else(|| json!({}), read);
    decode(&root, file)
}

fn save(preference: &Preference) -> Result<(), String> {
    let Some(path) = preference.file.clone() else {
        return Ok(());
    };
    let mut root = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|error| error.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error.to_string()),
    };
    if !root.is_object() {
        return Err("Model preferences are not an object".into());
    }
    root["recent"] = json!(preference.recent);
    root["favorite"] = json!(preference.favorite);
    root["variant"] = Value::Object(preference.variant.clone());
    let Some(parent) = path.parent() else {
        return Err("Model preference directory is unavailable".into());
    };
    let temporary = parent.join(format!(".model.json.{}", std::process::id()));
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| error.to_string())?;
    use std::io::Write as _;
    let written = file
        .write_all(root.to_string().as_bytes())
        .and_then(|()| std::fs::rename(&temporary, &path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

pub(crate) fn toggle_favorite(app: &mut App, model: &Value, profile: Option<&str>) {
    let Some(family) = crate::model::speed_family(model) else {
        return;
    };
    let mut item = json!({"providerID":model["providerID"],"modelID":model["id"]});
    if let Some(profile) = profile {
        item["profile"] = json!(profile);
    }
    let previous = preference(app).favorite.clone();
    let mut favorites = previous.clone();
    favorites.retain(|value| {
        value["profile"] != item["profile"]
            || (!same(value, &item)
                && info(app, value).and_then(crate::model::speed_family) != Some(family))
    });
    if favorites.len() == previous.len() {
        favorites.insert(0, item);
    }
    let pref = preference(app);
    pref.favorite = favorites;
    let snapshot = pref.clone();
    if let Err(error) = save(&snapshot) {
        preference(app).favorite = previous;
        warn(app, format!("Could not save model favorites: {error}"));
    }
}

pub(crate) fn commit(app: &mut App, model: &Value) {
    let (Some(provider), Some(id)) = (field(model, "providerID"), field(model, "id")) else {
        return;
    };
    let mut item = json!({"providerID":provider,"modelID":id});
    if let Some(profile) = field(model, "profile") {
        item["profile"] = json!(profile);
    }
    let pref = preference(app);
    pref.recent.retain(|entry| key(entry) != key(&item));
    pref.recent.insert(0, item.clone());
    pref.recent.truncate(10);
    if let Some(variant) = field(model, "variant") {
        pref.variant.insert(key(&item), json!(variant));
    } else {
        pref.variant.remove(&key(&item));
    }
    let snapshot = pref.clone();
    if let Err(error) = save(&snapshot) {
        warn(app, format!("Could not save model preferences: {error}"));
    }
}

pub(crate) fn key(model: &Value) -> String {
    let mut key = format!(
        "{}/{}",
        field(model, "providerID").unwrap_or_default(),
        field(model, "modelID").unwrap_or_default()
    );
    if let Some(profile) = model["profile"].as_str() {
        key.push_str("#profile=");
        key.push_str(&encode_component(profile));
    }
    key
}

fn encode_component(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

fn preference(app: &mut App) -> &mut Preference {
    app.actions.models.get_or_insert_with(load)
}

fn info<'a>(app: &'a App, model: &Value) -> Option<&'a Value> {
    app.models
        .iter()
        .find(|item| item["providerID"] == model["providerID"] && item["id"] == model["modelID"])
}

fn valid(app: &App, model: &Value) -> bool {
    info(app, model).is_some_and(|info| match model["profile"].as_str() {
        Some(profile) => info["profiles"]
            .as_array()
            .is_some_and(|profiles| profiles.iter().any(|item| item["name"] == profile)),
        None => {
            info["enabled"] == true
                || crate::model::is_antigravity(info)
                    && info["variants"]
                        .as_array()
                        .is_some_and(|variants| !variants.is_empty())
        }
    })
}

fn selection(app: &mut App) -> Option<Value> {
    let chosen = app
        .preferred_models
        .get(&app.id)
        .or_else(|| app.id.as_ref().map(|_| &app.transcript.info["model"]))
        .filter(|model| field(model, "providerID").is_some() && field(model, "id").is_some())
        .cloned();
    if let Some(model) = chosen {
        let mut value = json!({"providerID": model["providerID"], "modelID": model["id"]});
        for name in ["profile", "variant"] {
            if let Some(text) = model[name].as_str() {
                value[name] = json!(text);
            }
        }
        return Some(value);
    }
    if app.id.is_some() {
        return None;
    }
    let recent = preference(app).recent.clone();
    recent
        .into_iter()
        .find(|model| model.get("profile").is_some() || valid(app, model))
}

fn same(left: &Value, right: &Value) -> bool {
    left["providerID"] == right["providerID"] && left["modelID"] == right["modelID"]
}

pub(crate) fn variants(app: &App, model: &Value) -> Vec<String> {
    let Some(info) = info(app, model) else {
        return Vec::new();
    };
    let list = match model["profile"].as_str() {
        Some(profile) => info["profiles"]
            .as_array()
            .and_then(|profiles| profiles.iter().find(|item| item["name"] == profile))
            .and_then(|item| item["variants"].as_array()),
        None => info["variants"].as_array(),
    };
    list.into_iter()
        .flatten()
        .filter_map(|variant| {
            variant
                .as_str()
                .or_else(|| field(variant, "id"))
                .map(str::to_owned)
        })
        .collect()
}

fn warn(app: &mut App, message: String) {
    toast(app, Variant::Warning, None, message, 3000);
}

pub(crate) fn select(app: &mut App, input: &Value, variant: Option<Option<String>>) {
    let target = format!(
        "{}/{}",
        field(input, "providerID").unwrap_or_default(),
        field(input, "modelID").unwrap_or_default()
    );
    let Some(info) = info(app, input).cloned() else {
        warn(app, format!("Model {target} is not valid"));
        return;
    };
    let prior = selection(app);
    let same_provider = prior
        .as_ref()
        .is_some_and(|prior| prior["providerID"] == input["providerID"]);
    let same_model = same_provider
        && prior
            .as_ref()
            .is_some_and(|prior| prior["modelID"] == input["modelID"]);
    let prior_profile = prior
        .as_ref()
        .and_then(|prior| prior["profile"].as_str())
        .map(str::to_owned);
    let profile = match input.get("profile") {
        Some(profile) => profile.as_str().map(str::to_owned),
        None if same_provider => prior_profile.clone(),
        None => None,
    };
    let requires_antigravity_variant =
        crate::model::is_antigravity(&info) && info["enabled"] != true;
    let available = match &profile {
        None => info["enabled"] == true || requires_antigravity_variant,
        Some(name) => info["profiles"]
            .as_array()
            .is_some_and(|profiles| profiles.iter().any(|item| item["name"] == *name)),
    };
    if !available && !(profile.is_some() && same_provider && prior_profile == profile) {
        warn(
            app,
            match &profile {
                None => format!("Model {target} is unavailable for the provider default"),
                Some(name) => format!("Profile {name} is unavailable for {target}"),
            },
        );
        return;
    }
    let mut desired = json!({"providerID": input["providerID"], "modelID": input["modelID"]});
    if let Some(name) = &profile {
        desired["profile"] = json!(name);
    }
    if let Some(Some(requested)) = &variant
        && !variants(app, &desired).contains(requested)
    {
        warn(
            app,
            format!("Variant {requested} is not available for {target}"),
        );
        return;
    }
    let remembered = if same_model && prior_profile == profile {
        prior
            .as_ref()
            .and_then(|prior| prior["variant"].as_str())
            .map(str::to_owned)
    } else {
        preference(app)
            .variant
            .get(&key(&desired))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let chosen = variant.unwrap_or(remembered);
    if requires_antigravity_variant
        && !chosen
            .as_ref()
            .is_some_and(|chosen| variants(app, &desired).contains(chosen))
    {
        warn(app, format!("Select a listed variant for {target}"));
        return;
    }
    if let Some(prior) = &prior {
        let prior_variant = prior["variant"].clone();
        let store = &mut preference(app).variant;
        match prior_variant {
            Value::String(text) => {
                store.insert(key(prior), json!(text));
            }
            _ => {
                store.remove(&key(prior));
            }
        }
    }
    match &chosen {
        Some(text) => {
            preference(app).variant.insert(key(&desired), json!(text));
        }
        None => {
            preference(app).variant.remove(&key(&desired));
        }
    }
    let mut value = json!({"providerID": desired["providerID"], "id": desired["modelID"]});
    if let Some(name) = &profile {
        value["profile"] = json!(name);
    }
    if let Some(text) = &chosen {
        value["variant"] = json!(text);
    }
    if app.id.is_none() {
        commit(app, &value);
    }
    app.stage_model(value);
}

pub(crate) fn cycle(app: &mut App, forward: bool) {
    let Some(current) = selection(app) else {
        return;
    };
    let recent = preference(app).recent.clone();
    let Some(index) = recent.iter().position(|item| same(item, &current)) else {
        return;
    };
    let next = if forward {
        (index + 1) % recent.len()
    } else {
        (index + recent.len() - 1) % recent.len()
    };
    if app.current_agent().is_none() {
        return;
    }
    select(app, &recent[next], None);
}

pub(crate) fn favorite(app: &mut App, forward: bool) {
    let favorites = preference(app)
        .favorite
        .clone()
        .into_iter()
        .filter(|item| valid(app, item))
        .collect::<Vec<_>>();
    if favorites.is_empty() {
        toast(
            app,
            Variant::Info,
            None,
            "Add a favorite model to use this shortcut",
            3000,
        );
        return;
    }
    let index =
        selection(app).and_then(|current| favorites.iter().position(|item| same(item, &current)));
    let next = match index {
        None if forward => 0,
        None => favorites.len() - 1,
        Some(index) if forward => (index + 1) % favorites.len(),
        Some(index) => (index + favorites.len() - 1) % favorites.len(),
    };
    if app.current_agent().is_none() {
        return;
    }
    select(app, &favorites[next], None);
}

pub(crate) fn variant(app: &mut App) {
    let Some(current) = selection(app) else {
        return;
    };
    let list = variants(app, &current);
    if list.is_empty() {
        return;
    }
    let next = match current["variant"].as_str() {
        None => list[0].clone(),
        Some(variant) => match list.iter().position(|item| item == variant) {
            Some(index) if index + 1 < list.len() => list[index + 1].clone(),
            _ => list[0].clone(),
        },
    };
    let mut input = json!({"providerID": current["providerID"], "modelID": current["modelID"]});
    if let Some(profile) = current["profile"].as_str() {
        input["profile"] = json!(profile);
    }
    select(app, &input, Some(Some(next)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::Selection, palette::Command, terminal::Key};
    use ycoding_client::Location;

    fn model(provider: &str, id: &str, extra: Value) -> Value {
        let mut value =
            json!({"providerID": provider, "id": id, "name": id, "enabled": true, "variants": []});
        for (key, field) in extra.as_object().into_iter().flatten() {
            value[key] = field.clone();
        }
        value
    }

    fn pref(provider: &str, id: &str) -> Value {
        json!({"providerID": provider, "modelID": id})
    }

    fn app(session: bool) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        if session {
            app.transcript.info = json!({"id": "ses_palette_keyboard", "agent": "build", "model": {"providerID": "test", "id": "a"}});
        } else {
            app.id = None;
        }
        app.online = true;
        app.fresh = true;
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.models = vec![
            model(
                "test",
                "a",
                json!({"variants": [{"id": "low"}, {"id": "high"}]}),
            ),
            model("test", "b", json!({})),
            model(
                "other",
                "c",
                json!({"enabled": false, "profiles": [{"name": "team", "variants": ["fast"]}]}),
            ),
        ];
        app.actions.models = Some(Preference {
            recent: vec![pref("test", "a"), pref("test", "b"), pref("gone", "x")],
            favorite: vec![
                pref("gone", "x"),
                pref("test", "b"),
                json!({"providerID": "other", "modelID": "c", "profile": "team"}),
            ],
            variant: Map::new(),
            file: None,
        });
        app
    }

    fn chosen(app: &App) -> Value {
        app.preferred_models[&app.id].clone()
    }

    #[test]
    fn decode_keeps_valid_entries_like_the_bun_repository() {
        let preference = decode(
            &json!({
                "recent": [{"providerID": "p", "modelID": "m"}, {"providerID": "", "modelID": "m"}, {"providerID": "p", "modelID": "n", "profile": ""}, {"providerID": "p", "modelID": "o", "profile": "a b"}],
                "favorite": "nope",
                "variant": {"p/m": "high", "": "x", "p/n": 3},
            }),
            None,
        );
        assert_eq!(
            preference.recent,
            vec![
                pref("p", "m"),
                json!({"providerID": "p", "modelID": "o", "profile": "a b"})
            ]
        );
        assert!(preference.favorite.is_empty());
        assert_eq!(preference.variant.len(), 1);
        assert_eq!(key(&preference.recent[1]), "p/o#profile=a%20b");
    }

    #[test]
    fn model_cycle_follows_recent_models_and_keys() {
        let size = (110, 50);
        let mut app = app(true);
        app.press(Key::Function(11, false), size);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
        app.press(Key::Function(11, false), size);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Model gone/x is not valid"
        );
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
        app.press(Key::Function(2, true), size);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "a"}));
        app.press(Key::Function(2, true), size);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Model gone/x is not valid"
        );
        let mut stranger = self::app(true);
        stranger.transcript.info["model"] = json!({"providerID": "elsewhere", "id": "z"});
        stranger.press(Key::Function(11, false), size);
        assert!(stranger.preferred_models.is_empty());
    }

    #[test]
    fn f2_opens_all_screens_unless_rebound_to_cycle_recent_models() {
        let size = (110, 50);
        let mut app = app(true);
        app.press(Key::Function(2, false), size);
        assert!(app.finder_open());
        app.press(Key::Function(11, false), size);
        assert!(app.preferred_models.is_empty());
        app.press(Key::Escape, size);
        assert!(!app.finder_open());

        app.apply_settings(crate::settings::Settings::with(
            json!({"keybinds": {"model_cycle_recent": "f2"}}),
        ));
        app.press(Key::Function(11, false), size);
        assert!(app.preferred_models.is_empty());
        app.press(Key::Function(2, false), size);
        assert!(!app.finder_open());
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
    }

    #[test]
    fn variant_cycle_walks_the_model_variants_and_remembers_them() {
        let size = (110, 50);
        let mut app = app(true);
        app.press(Key::Ctrl('t'), size);
        assert_eq!(
            chosen(&app),
            json!({"providerID": "test", "id": "a", "variant": "low"})
        );
        app.press(Key::Ctrl('t'), size);
        assert_eq!(chosen(&app)["variant"], "high");
        app.press(Key::Ctrl('t'), size);
        assert_eq!(chosen(&app)["variant"], "low");
        app.press(Key::Function(11, false), size);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
        app.press(Key::Function(2, true), size);
        assert_eq!(
            chosen(&app),
            json!({"providerID": "test", "id": "a", "variant": "low"})
        );
        app.preferred_models
            .insert(app.id.clone(), json!({"providerID": "test", "id": "b"}));
        app.press(Key::Ctrl('t'), size);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
    }

    #[test]
    fn variant_change_during_a_running_turn_is_staged_for_the_next_prompt() {
        let mut app = app(true);
        app.transcript.running = true;
        let original = app.transcript.info["model"].clone();
        assert!(app.press(Key::Ctrl('t'), (110, 50)).is_none());
        assert_eq!(app.transcript.info["model"], original);
        assert_eq!(chosen(&app)["variant"], "low");
    }

    #[test]
    fn favorite_cycle_skips_invalid_models_and_keeps_profiles() {
        let mut app = app(true);
        crate::actions::run(&mut app, Command::FavoriteCycle);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
        crate::actions::run(&mut app, Command::FavoriteCycle);
        assert_eq!(
            chosen(&app),
            json!({"providerID": "other", "id": "c", "profile": "team"})
        );
        crate::actions::run(&mut app, Command::FavoriteCycleReverse);
        assert_eq!(chosen(&app), json!({"providerID": "test", "id": "b"}));
        let mut empty = self::app(true);
        empty.actions.models.as_mut().unwrap().favorite.clear();
        crate::actions::run(&mut empty, Command::FavoriteCycleReverse);
        let toast = empty.actions.toast.as_ref().unwrap();
        assert_eq!(
            (toast.variant, toast.message.as_str()),
            (Variant::Info, "Add a favorite model to use this shortcut")
        );
        let mut fresh = self::app(true);
        fresh.transcript.info["model"] = json!({"providerID": "elsewhere", "id": "z"});
        crate::actions::run(&mut fresh, Command::FavoriteCycleReverse);
        assert_eq!(
            chosen(&fresh),
            json!({"providerID": "other", "id": "c", "profile": "team"})
        );
    }

    #[test]
    fn favorite_toggle_removes_existing_speed_routes_in_the_same_family() {
        let mut app = app(true);
        let base = app.models[0].clone();
        app.models.push(model(
            "test",
            "accelerated",
            json!({"speed":{"base":"a","tier":"fast"}}),
        ));
        app.actions.models.as_mut().unwrap().favorite = vec![
            pref("test", "accelerated"),
            json!({"providerID":"test","modelID":"accelerated","profile":"work"}),
            pref("other", "a"),
        ];
        toggle_favorite(&mut app, &base, None);
        let favorites = &app.actions.models.as_ref().unwrap().favorite;
        assert_eq!(favorites.len(), 2);
        assert_eq!(favorites[0]["profile"], "work");
        assert_eq!(favorites[1], pref("other", "a"));
    }

    #[test]
    fn landing_cycles_from_the_recent_fallback_and_records_recent() {
        let mut app = app(false);
        crate::actions::run(&mut app, Command::ModelCycle);
        assert_eq!(
            app.preferred_models[&None],
            json!({"providerID": "test", "id": "b"})
        );
        assert_eq!(
            app.actions.models.as_ref().unwrap().recent[0],
            pref("test", "b")
        );
        crate::actions::run(&mut app, Command::ModelCycle);
        assert_eq!(
            app.preferred_models[&None],
            json!({"providerID": "test", "id": "a"})
        );
    }
}
