use crate::wire::field;
use serde_json::{Value, json};

pub(crate) const CATALOG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) enum Stage {
    List,
    Provider {
        integration: String,
        serial: u64,
        loading: bool,
    },
    Profile(Value),
    Speed(Value),
    Variant(Value, Option<String>),
}

fn model_ref(model: &Value) -> Value {
    json!({"providerID":model["providerID"], "id":model["id"]})
}

impl Stage {
    fn model<'a>(&self, models: &'a [Value]) -> Option<&'a Value> {
        let (Self::Profile(target) | Self::Speed(target) | Self::Variant(target, _)) = self else {
            return None;
        };
        models.iter().find(|model| {
            model["providerID"] == target["providerID"]
                && model["id"] == target["id"]
                && model["status"] != "deprecated"
                && (!is_antigravity(target)
                    || model["enabled"] == target["enabled"]
                        && model["variants"] == target["variants"])
        })
    }

    pub(crate) fn can_clear_variant(&self, models: &[Value], current: &Value) -> bool {
        let Self::Variant(_, profile) = self else {
            return false;
        };
        self.model(models).is_some_and(|model| {
            current["providerID"] == model["providerID"]
                && current["id"] == model["id"]
                && current["profile"].as_str() == profile.as_deref()
                && current["variant"].is_string()
                && match profile {
                    Some(name) => profiles(model).any(|p| p["name"] == *name),
                    None => model["enabled"] == true,
                }
        })
    }
}

fn selectable(model: &Value) -> bool {
    model["status"] != "deprecated"
        && (model["enabled"] == true || profiles(model).next().is_some())
}

fn speed_of(model: &Value) -> Option<(&str, &str)> {
    Some((
        model["speed"]["base"].as_str()?,
        model["speed"]["tier"].as_str()?,
    ))
}

fn speed_rows<'a>(models: &'a [Value], base: &Value) -> Vec<(&'static str, &'a Value)> {
    if speed_of(base).is_some() {
        return Vec::new();
    }
    [("fast", "Fast"), ("ultrafast", "Ultrafast")]
        .into_iter()
        .filter_map(|(tier, label)| {
            models
                .iter()
                .find(|model| {
                    model["providerID"] == base["providerID"]
                        && speed_of(model) == base["id"].as_str().map(|id| (id, tier))
                        && selectable(model)
                })
                .map(|model| (label, model))
        })
        .collect()
}

pub(crate) fn speed_stage(models: &[Value], base: &Value) -> Option<Stage> {
    (!speed_rows(models, base).is_empty()).then(|| Stage::Speed(model_ref(base)))
}

pub(crate) enum Pick {
    Model(Value),
    Profile(Value, Option<String>),
    Selection(Value),
}

pub(crate) fn is_antigravity(model: &Value) -> bool {
    model["providerID"] == "antigravity" && model["id"] != "headless"
}

struct Picker {
    select: crate::dialog::Select,
    options: Vec<crate::dialog::SelectOption>,
    view: crate::dialog::View,
    checked: Vec<usize>,
    viewport: usize,
}

fn picker_width(size: (usize, usize)) -> usize {
    crate::dialog::bounded_width(size.0, crate::dialog::PANEL_WIDTH)
}

fn dialog_state(app: &crate::session::App, size: (usize, usize)) -> Option<Picker> {
    let crate::session::Modal::Models {
        selected,
        filter,
        stage,
    } = &app.modal
    else {
        return None;
    };
    let compact = size.1 < 16;
    let query = filter.text();
    let choices = options(
        &app.models,
        stage,
        &query,
        app.actions.models.as_ref(),
        &app.providers,
    );
    let selected = (*selected).min(choices.len().saturating_sub(1));
    let grouped = !compact && query.trim().is_empty();
    let width = picker_width(size);
    let first_catalog = choices.iter().position(|choice| choice.catalog);
    let mut checked = Vec::new();
    let options = choices
        .into_iter()
        .enumerate()
        .map(|(index, mut choice)| {
            let (title, description) = match choice.category.as_str() {
                "Recent" | "Favorites" if !choice.catalog => (choice.title, choice.description),
                _ if choice.catalog && !query.trim().is_empty() => {
                    (choice.title, choice.description)
                }
                _ if choice.catalog && (grouped || compact) => (
                    choice.heading_title.unwrap_or(choice.title),
                    compact.then(|| choice.category.clone()),
                ),
                _ => (choice.title, None),
            };
            if let (Pick::Model(model), Some(diagnostics)) = (&mut choice.pick, &app.diagnostics) {
                let current = app
                    .preferred_models
                    .get(&app.id)
                    .unwrap_or(&app.transcript.info["model"]);
                let observed = &diagnostics["model"];
                if app.id.is_some()
                    && is_antigravity(model)
                    && model["id"] == observed["id"]
                    && ["providerID", "id", "variant", "profile"]
                        .iter()
                        .all(|key| observed[*key] == current[*key])
                    && let Some(capacity) =
                        diagnostics["context"]["limit"].as_f64().filter(|limit| {
                            *limit > 0.0 && *limit < u64::MAX as f64 && limit.fract() == 0.0
                        })
                {
                    model["limit"]["context"] = json!(capacity as u64);
                }
            }
            let footer = if matches!(stage, Stage::Variant(..)) {
                String::new()
            } else {
                row_metadata(&choice.pick, stage, width, &title)
            };
            let current = match &choice.pick {
                Pick::Selection(value) if matches!(stage, Stage::Variant(..)) => {
                    let selected = app
                        .preferred_models
                        .get(&app.id)
                        .unwrap_or(&app.transcript.info["model"]);
                    value["providerID"] == selected["providerID"]
                        && value["id"] == selected["id"]
                        && value["profile"] == selected["profile"]
                        && value["variant"].is_string()
                        && value["variant"] == selected["variant"]
                }
                _ => false,
            };
            if current {
                checked.push(index);
            }
            crate::dialog::SelectOption {
                title,
                description,
                category: if grouped {
                    choice.category
                } else {
                    String::new()
                },
                keywords: String::new(),
                footer,
                status: false,
                current: false,
            }
        })
        .collect::<Vec<_>>();
    let mut view = crate::dialog::View::new(&options, "", &[]);
    if !compact
        && query.trim().is_empty()
        && let Some(first) = first_catalog
    {
        view.section_before(first, "All Models");
    }
    let viewport = if matches!(stage, Stage::Variant(..)) {
        crate::history::variant_viewport(size, &view)
    } else if compact {
        crate::dialog::bounded_height(size.1, size.1)
            .saturating_sub(2)
            .min(options.len().max(1))
    } else {
        crate::dialog::dialog_viewport(size, &view)
    };
    let mut select = crate::dialog::Select {
        filter: filter.clone(),
        selected,
        offset: 0,
    };
    select.move_to(select.selected, &view, viewport, select.selected != 0);
    Some(Picker {
        select,
        options,
        view,
        checked,
        viewport,
    })
}

pub(crate) fn panel(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<crate::dialog::Panel> {
    let picker = dialog_state(app, size)?;
    render_picker(app, size, &picker)
}

fn render_picker(
    app: &crate::session::App,
    size: (usize, usize),
    picker: &Picker,
) -> Option<crate::dialog::Panel> {
    let Picker {
        select,
        options,
        view,
        checked,
        viewport,
    } = picker;
    let crate::session::Modal::Models { stage, .. } = &app.modal else {
        return None;
    };
    if matches!(stage, Stage::Variant(..)) {
        let current = app
            .preferred_models
            .get(&app.id)
            .unwrap_or(&app.transcript.info["model"]);
        let clear = stage.can_clear_variant(&app.models, current);
        let has_variants = !self::options(
            &app.models,
            stage,
            "",
            app.actions.models.as_ref(),
            &app.providers,
        )
        .is_empty();
        return Some(crate::history::variant_panel(
            select,
            options,
            view,
            size,
            checked,
            (clear, has_variants),
        ));
    }
    let title = title(stage, &app.models, &app.providers);
    let height = if size.1 < 16 {
        (viewport + 6) * 2
    } else {
        size.1
    };
    let mut panel = crate::dialog::select_panel(
        title,
        select,
        options,
        view,
        (size.0, height),
        crate::dialog::Layout::Dialog,
    );
    if size.1 < 16 {
        panel.lines = panel
            .lines
            .into_iter()
            .enumerate()
            .filter_map(|(index, line)| {
                (index == 2 || index == 5 || (index >= 7 && index < 7 + viewport)).then_some(line)
            })
            .take(crate::dialog::bounded_height(size.1, size.1))
            .collect();
        panel.y = 0;
        panel.cursor = panel
            .cursor
            .map(|(column, _)| (column, 1))
            .filter(|_| size.1 >= 2);
    }
    let original = (panel.x, panel.y);
    (panel.x, panel.y) = crate::dialog::centered_origin(size, panel.width, panel.lines.len());
    if let Some((column, row)) = &mut panel.cursor {
        *column = column.saturating_sub(original.0) + panel.x;
        *row = row.saturating_sub(original.1) + panel.y;
    }
    panel.cursor = panel.cursor.filter(|(column, row)| {
        *column < panel.x + panel.width && *column < size.0 && *row < size.1
    });
    Some(panel)
}

pub(crate) fn title<'a>(stage: &Stage, models: &[Value], providers: &'a [Value]) -> &'a str {
    match stage {
        Stage::List => "Select model",
        Stage::Provider { loading: true, .. } => "Loading integration models…",
        Stage::Provider {
            integration,
            loading: false,
            ..
        } => provider_for_integration(providers, models, integration)
            .and_then(|id| {
                providers
                    .iter()
                    .find(|provider| field(provider, "id") == Some(id))
            })
            .and_then(|provider| field(provider, "name"))
            .unwrap_or("Select model"),
        Stage::Profile(_) => "Select profile",
        Stage::Speed(_) => "Select speed",
        Stage::Variant(..) => "Select variant",
    }
}

pub(crate) fn hit(
    app: &crate::session::App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    let picker = dialog_state(app, size)?;
    let panel = render_picker(app, size, &picker)?;
    if !(panel.x..panel.x + panel.width).contains(&col) {
        return None;
    }
    let row = row.checked_sub(panel.y)?;
    if row >= panel.lines.len() {
        return None;
    }
    let list_top = if matches!(
        &app.modal,
        crate::session::Modal::Models {
            stage: Stage::Variant(..),
            ..
        }
    ) {
        crate::history::variant_list_top(size)
    } else if size.1 < 16 {
        2
    } else {
        crate::dialog::LIST_TOP
    };
    let row = row.checked_sub(list_top)? + crate::dialog::LIST_TOP;
    picker.select.hit(&picker.view, row, picker.viewport)
}

pub(crate) fn choose_catalog_model(
    model: Value,
    current: &Value,
    preference: Option<&crate::cycle::Preference>,
) -> Result<Value, Stage> {
    let sole_route = {
        let mut named = profiles(&model)
            .filter_map(|profile| Some((field(profile, "name")?, profile["active"] == true)));
        let first = named.next();
        match (model["enabled"] == true, first, named.next()) {
            (true, None, _) => Some(None),
            (false, Some((name, true)), None) => Some(Some(name.to_owned())),
            _ => None,
        }
    };
    let Some(profile) = sole_route else {
        return Err(Stage::Profile(model_ref(&model)));
    };
    if current["providerID"] == model["providerID"]
        && (current["id"] == model["id"] || current["profile"].is_string())
        && current["profile"].as_str() != profile.as_deref()
    {
        return Err(Stage::Profile(model_ref(&model)));
    }
    advance(model, profile, current, preference)
}

pub(crate) fn advance(
    model: Value,
    profile: Option<String>,
    current: &Value,
    preference: Option<&crate::cycle::Preference>,
) -> Result<Value, Stage> {
    let mut target = json!({"providerID":model["providerID"],"modelID":model["id"]});
    if let Some(name) = &profile {
        target["profile"] = json!(name);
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
    let next = Stage::Variant(model_ref(&model), profile);
    let choices = options(std::slice::from_ref(&model), &next, "", None, &[]);
    if choices.is_empty() {
        let mut selection = model_ref(&model);
        if let Some(name) = target.get("profile") {
            selection["profile"] = name.clone();
        }
        return Ok(selection);
    }
    if let Some(variant) = remembered {
        for choice in choices {
            if let Pick::Selection(value) = choice.pick
                && value["variant"].as_str() == Some(variant)
            {
                return Ok(value);
            }
        }
    }
    Err(next)
}

pub(crate) struct OptionRow {
    pub title: String,
    pub pick: Pick,
    category: String,
    description: Option<String>,
    heading_title: Option<String>,
    keywords: String,
    catalog: bool,
}

impl OptionRow {
    fn new(title: impl Into<String>, pick: Pick) -> Self {
        Self {
            title: title.into(),
            pick,
            category: String::new(),
            description: None,
            heading_title: None,
            keywords: String::new(),
            catalog: false,
        }
    }
}

impl Pick {
    fn route<'a>(&'a self, stage: &'a Stage) -> Option<(&'a Value, Option<&'a str>)> {
        match (self, stage) {
            (Self::Model(model), _) => Some((model, None)),
            (Self::Profile(model, profile), _) => Some((model, profile.as_deref())),
            (Self::Selection(_), Stage::Variant(model, profile)) => {
                Some((model, profile.as_deref()))
            }
            _ => None,
        }
    }
}

fn context_window(model: &Value, profile: Option<&str>) -> String {
    let limit = match profile {
        Some(name) => profiles(model)
            .find(|entry| field(entry, "name") == Some(name))
            .and_then(|entry| entry["context"].as_u64())
            .filter(|value| *value > 0),
        None if profiles(model).next().is_some() => {
            let mut first = None;
            let mut missing = false;
            for context in
                profiles(model).map(|entry| entry["context"].as_u64().filter(|value| *value > 0))
            {
                match context {
                    Some(value) if first.is_some_and(|first| first != value) => {
                        return "Varies".into();
                    }
                    Some(value) => first = Some(value),
                    None => missing = true,
                }
            }
            if missing { None } else { first }
        }
        None if model["enabled"] == true || is_antigravity(model) => model["limit"]["context"]
            .as_u64()
            .filter(|value| *value > 0),
        None => None,
    };
    let Some(limit) = limit else {
        return "Unavailable".into();
    };
    for (unit, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        let whole = limit / unit;
        if whole != 0 {
            let fraction = (limit % unit) / (unit / 10);
            return if fraction == 0 || whole >= 100 {
                format!("{whole}{suffix}")
            } else {
                format!("{whole}.{fraction}{suffix}")
            };
        }
    }
    limit.to_string()
}

fn row_metadata(pick: &Pick, stage: &Stage, width: usize, title: &str) -> String {
    use crate::terminal::{cell_width, safe, trim_cells};
    let Some((model, profile)) = pick.route(stage) else {
        return String::new();
    };
    let visible = width.saturating_sub(8 + crate::dialog::INSET_RIGHT);
    let title_room = cell_width(&safe(title)).min(visible.div_ceil(2));
    let budget = visible.saturating_sub(title_room).min(48);
    let context = context_window(model, profile);
    let context = if context == "Unavailable" && budget < 18 {
        "—"
    } else {
        &context
    };
    if matches!(pick, Pick::Model(_)) {
        return if context == "Unavailable" || context == "—" {
            String::new()
        } else {
            trim_cells(context, budget)
        };
    }
    let account = safe(profile.unwrap_or("provider default"));
    let account_budget = budget.saturating_sub(cell_width(context) + 3);
    if account_budget < 4 {
        trim_cells(context, budget)
    } else {
        format!("{context} · {}", trim_cells(&account, account_budget))
    }
}

fn profiles(model: &Value) -> impl Iterator<Item = &Value> {
    model["profiles"].as_array().into_iter().flatten()
}

pub(crate) fn provider_for_integration<'a>(
    providers: &'a [Value],
    models: &[Value],
    integration: &str,
) -> Option<&'a str> {
    let mut matches = providers.iter().filter_map(|provider| {
        let id = field(provider, "id")?;
        (id == integration || field(provider, "integrationID") == Some(integration)).then_some(id)
    });
    matches
        .clone()
        .find(|id| {
            models.iter().any(|model| {
                field(model, "providerID") == Some(*id) && model["status"] != "deprecated"
            })
        })
        .or_else(|| matches.next())
}

pub(crate) fn pending_provider(modal: &crate::session::Modal) -> Option<u64> {
    match modal {
        crate::session::Modal::Models {
            stage:
                Stage::Provider {
                    serial,
                    loading: true,
                    ..
                },
            ..
        } => Some(*serial),
        _ => None,
    }
}

pub(crate) struct ProviderCatalog {
    pub(crate) models: Vec<Value>,
    pub(crate) providers: Vec<Value>,
}

fn profile_limits_result(
    result: Result<ycoding_client::Domain, ycoding_client::Error>,
) -> std::io::Result<Vec<Value>> {
    match result {
        Ok(value) => {
            let mut value = crate::wire::decode(value)?;
            value["data"]
                .as_array_mut()
                .map(std::mem::take)
                .ok_or_else(|| std::io::Error::other("Invalid model profile limits"))
        }
        Err(ycoding_client::Error::Server { type_name, payload })
            if type_name == "ycoding.v5.ConnectorError" =>
        {
            let payload = crate::wire::decode(payload)?;
            if payload["code"].as_str() == Some("unknown_operation") {
                Ok(Vec::new())
            } else {
                Err(std::io::Error::other("model.profileLimits was rejected"))
            }
        }
        Err(error) => Err(std::io::Error::other(format!(
            "model.profileLimits failed: {error}"
        ))),
    }
}

const PROFILE_LIMITS_TIMEOUT: std::time::Duration = CATALOG_TIMEOUT;

async fn call_profile_limits<F>(call: F) -> std::io::Result<Vec<Value>>
where
    F: std::future::Future<Output = Result<ycoding_client::Domain, ycoding_client::Error>>,
{
    call_profile_limits_with_timeout(call, PROFILE_LIMITS_TIMEOUT).await
}

async fn call_profile_limits_with_timeout<F>(
    call: F,
    limit: std::time::Duration,
) -> std::io::Result<Vec<Value>>
where
    F: std::future::Future<Output = Result<ycoding_client::Domain, ycoding_client::Error>>,
{
    let result = compio::time::timeout(limit, call)
        .await
        .map_err(|_| std::io::Error::other("model.profileLimits timed out"))?;
    profile_limits_result(result)
}

pub(crate) async fn refresh_provider_catalog(
    client: &ycoding_client::Client,
    location: &ycoding_client::Location,
) -> std::io::Result<ProviderCatalog> {
    let read = |operation| async move {
        let result = compio::time::timeout(
            CATALOG_TIMEOUT,
            client.call(
                operation,
                ycoding_client::Scope::Location(location.clone()),
                crate::wire::encode(json!({"query":{}})),
            ),
        )
        .await
        .map_err(|_| std::io::Error::other(format!("{operation} timed out")))?
        .map_err(|error| std::io::Error::other(format!("{operation} failed: {error}")))?;
        let mut result = crate::wire::decode(result)?;
        result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| std::io::Error::other("Invalid provider model catalog"))
    };
    let limits = async {
        if !client.has_matching_contract() {
            return Ok(Vec::new());
        }
        call_profile_limits(client.call(
            "model.profileLimits",
            ycoding_client::Scope::Location(location.clone()),
            crate::wire::encode(json!({"query":{}})),
        ))
        .await
    };
    let (mut models, providers, limits) =
        futures_util::try_join!(read("model.list"), read("provider.list"), limits)?;
    let limits = limits
        .into_iter()
        .filter_map(|limit| {
            Some((
                (
                    limit["providerID"].as_str()?.to_owned(),
                    limit["modelID"].as_str()?.to_owned(),
                    limit["profile"].as_str()?.to_owned(),
                ),
                limit.get("context")?.clone(),
            ))
        })
        .collect::<std::collections::HashMap<_, _>>();
    for entry in &mut models {
        let provider = entry["providerID"].as_str().unwrap_or_default().to_owned();
        let id = entry["id"].as_str().unwrap_or_default().to_owned();
        if let Some(profiles) = entry["profiles"].as_array_mut() {
            for profile in profiles {
                if let Some(context) = profile["name"]
                    .as_str()
                    .and_then(|name| limits.get(&(provider.clone(), id.clone(), name.to_owned())))
                {
                    profile["context"] = context.clone();
                }
            }
        }
    }
    Ok(ProviderCatalog { models, providers })
}

fn provider_name(providers: &[Value], provider: &str) -> String {
    if provider == "antigravity"
        && !providers
            .iter()
            .any(|entry| field(entry, "id") == Some(provider))
    {
        return "Antigravity".into();
    }
    let label = providers
        .iter()
        .find(|entry| field(entry, "id") == Some(provider))
        .map_or_else(
            || crate::connect::name(&json!({"id": provider})),
            crate::connect::name,
        );
    if label.is_empty() {
        provider.to_owned()
    } else {
        label
    }
}

fn catalog_rows(
    models: &[Value],
    preference: Option<&crate::cycle::Preference>,
    providers: &[Value],
    searching: bool,
) -> Vec<OptionRow> {
    let mut identities = std::collections::HashSet::new();
    let mut catalog = models
        .iter()
        .filter(|model| model["status"] != "deprecated")
        .filter(|model| {
            model["enabled"] == true
                || profiles(model).next().is_some()
                || is_antigravity(model)
                    && model["variants"]
                        .as_array()
                        .is_some_and(|variants| !variants.is_empty())
        })
        .filter_map(|model| Some((field(model, "providerID")?, field(model, "id")?, model)))
        .filter(|(provider, id, _)| identities.insert((*provider, *id)))
        .collect::<Vec<_>>();
    let mut names = std::collections::HashMap::new();
    for (provider, id, model) in &catalog {
        *names
            .entry((*provider, field(model, "name").unwrap_or(id)))
            .or_insert(0) += 1;
    }
    let model_title = |provider, id, model: &Value| {
        let name = field(model, "name").unwrap_or(id);
        if names.get(&(provider, name)).is_some_and(|count| *count > 1) {
            format!("{name} · {id}")
        } else {
            name.to_owned()
        }
    };
    catalog.sort_by(|&(a_provider, a_id, a), &(b_provider, b_id, b)| {
        let released = |model: &Value| {
            model["time"]["released"]
                .as_f64()
                .filter(|date| date.is_finite() && *date > 0.0)
                .unwrap_or_default()
        };
        provider_name(providers, a_provider)
            .cmp(&provider_name(providers, b_provider))
            .then_with(|| a_provider.cmp(b_provider))
            .then_with(|| released(b).total_cmp(&released(a)))
            .then_with(|| {
                field(a, "name")
                    .unwrap_or(a_id)
                    .cmp(field(b, "name").unwrap_or(b_id))
            })
            .then_with(|| a_id.cmp(b_id))
    });
    let mut rows = Vec::new();
    let mut shown = std::collections::HashSet::new();
    if !searching && let Some(preference) = preference {
        for (category, entries) in [
            ("Recent", &preference.recent),
            ("Favorites", &preference.favorite),
        ] {
            for entry in entries {
                let Some(&(provider, id, model)) = catalog.iter().find(|&&(provider, id, _)| {
                    entry["providerID"] == provider && entry["modelID"] == id
                }) else {
                    continue;
                };
                if !shown.insert((provider, id)) {
                    continue;
                }
                let title = model_title(provider, id, model);
                let display = provider_name(providers, provider);
                let mut row = if category == "Favorites" {
                    OptionRow::new(format!("{display}/{title}"), Pick::Model(model.clone()))
                } else {
                    let mut row = OptionRow::new(title, Pick::Model(model.clone()));
                    row.description = Some(display);
                    row
                };
                row.category = category.into();
                row.keywords = format!("{provider} {id}");
                rows.push(row);
            }
        }
    }
    let bases = catalog
        .iter()
        .filter(|(_, _, model)| speed_of(model).is_none())
        .map(|(provider, id, _)| (*provider, *id))
        .collect::<std::collections::HashSet<_>>();
    for (provider, id, model) in catalog {
        if speed_of(model).is_some_and(|(base, _)| bases.contains(&(provider, base))) {
            continue;
        }
        if !shown.insert((provider, id)) {
            continue;
        }
        let name = provider_name(providers, provider);
        let title = model_title(provider, id, model);
        let mut row = OptionRow::new(
            if searching {
                title.clone()
            } else {
                format!("{name}/{title}")
            },
            Pick::Model(model.clone()),
        );
        if searching {
            row.description = Some(name.clone());
        }
        row.category = if matches!(name.as_str(), "Recent" | "Favorites")
            || providers.iter().any(|entry| {
                field(entry, "id") != Some(provider) && field(entry, "name") == Some(name.as_str())
            }) {
            format!("{name} ({provider})")
        } else {
            name
        };
        row.keywords = format!("{provider} {id}");
        row.catalog = true;
        row.heading_title = Some(title.clone());
        rows.push(row);
    }
    rows
}

pub(crate) fn options(
    models: &[Value],
    stage: &Stage,
    filter: &str,
    preference: Option<&crate::cycle::Preference>,
    providers: &[Value],
) -> Vec<OptionRow> {
    let mut rows = Vec::new();
    match stage {
        Stage::List => {
            rows = catalog_rows(models, preference, providers, !filter.trim().is_empty())
        }
        Stage::Provider {
            integration,
            loading: false,
            ..
        } => {
            let scoped = provider_for_integration(providers, models, integration)
                .map(|provider| {
                    models
                        .iter()
                        .filter(|model| field(model, "providerID") == Some(provider))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            rows = catalog_rows(&scoped, None, providers, !filter.trim().is_empty());
        }
        Stage::Provider { loading: true, .. } => {}
        Stage::Profile(_) => {
            let Some(model) = stage.model(models) else {
                return rows;
            };
            if model["enabled"] == true {
                rows.push(OptionRow::new(
                    "Provider default",
                    Pick::Profile(model.clone(), None),
                ));
            }
            for name in profiles(model).filter_map(|profile| field(profile, "name")) {
                rows.push(OptionRow::new(
                    name,
                    Pick::Profile(model.clone(), Some(name.into())),
                ));
            }
        }
        Stage::Speed(_) => {
            let Some(model) = stage.model(models) else {
                return rows;
            };
            rows.push(OptionRow::new("Standard", Pick::Model(model.clone())));
            for (label, speed) in speed_rows(models, model) {
                rows.push(OptionRow::new(label, Pick::Model(speed.clone())));
            }
        }
        Stage::Variant(_, profile) => {
            let Some(model) = stage.model(models) else {
                return rows;
            };
            let mut choice = model_ref(model);
            if let Some(profile) = profile {
                choice["profile"] = json!(profile);
            }
            let variants = match profile {
                Some(name) => profiles(model)
                    .find(|profile| profile["name"] == *name)
                    .and_then(|profile| profile["variants"].as_array()),
                None if model["enabled"] == true || is_antigravity(model) => {
                    model["variants"].as_array()
                }
                None => None,
            };
            for variant in variants.into_iter().flatten() {
                if let Some(id) = variant.as_str().or_else(|| field(variant, "id")) {
                    let mut value = choice.clone();
                    value["variant"] = json!(id);
                    rows.push(OptionRow::new(id, Pick::Selection(value)));
                }
            }
        }
    }
    if filter.trim().is_empty() {
        return rows;
    }
    let fields = rows
        .iter()
        .map(|row| {
            vec![
                row.title.as_str(),
                row.description.as_deref().unwrap_or_default(),
                row.keywords.as_str(),
            ]
        })
        .collect::<Vec<_>>();
    let order = crate::fuzzy::rank(filter, &fields, |_, _, score| score);
    let mut rows = rows.into_iter().map(Some).collect::<Vec<_>>();
    let mut matches = order
        .into_iter()
        .filter_map(|index| rows[index].take())
        .collect::<Vec<_>>();
    if matches!(stage, Stage::List | Stage::Provider { .. }) {
        matches.sort_by(|a, b| {
            let key = |row: &OptionRow| match &row.pick {
                Pick::Model(model) => search_model_key(model),
                _ => (
                    String::new(),
                    Vec::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
            };
            let a = key(a);
            let b = key(b);
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.4.cmp(&b.4))
        });
    }
    matches
}

fn search_model_key(model: &Value) -> (String, Vec<u64>, String, String, String) {
    let id = field(model, "id").unwrap_or_default();
    let name = field(model, "name").unwrap_or(id);
    let start = name
        .char_indices()
        .find(|(_, ch)| ch.is_ascii_digit())
        .map(|(index, _)| index);
    let (prefix, version, suffix) = match start {
        Some(start) => {
            let end = name[start..]
                .char_indices()
                .find(|(_, ch)| !ch.is_ascii_digit() && *ch != '.')
                .map_or(name.len(), |(offset, _)| start + offset);
            let version = name[start..end]
                .split('.')
                .filter_map(|part| part.parse().ok())
                .collect();
            (
                &name[..start],
                version,
                name[end..]
                    .trim_matches(|ch: char| !ch.is_alphanumeric())
                    .to_lowercase(),
            )
        }
        None => (name, Vec::new(), String::new()),
    };
    let family = field(model, "family")
        .unwrap_or(prefix)
        .trim_matches(|ch: char| !ch.is_alphanumeric())
        .to_lowercase();
    (
        family,
        version,
        suffix,
        name.to_lowercase(),
        field(model, "providerID")
            .unwrap_or_default()
            .to_lowercase(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        session::{App, Modal},
        terminal::{Editor, Key},
    };

    fn routed_picker() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_model".into()),
        );
        app.models = vec![
            json!({"providerID":"acme","id":"canonical","name":"Canonical","enabled":true,"limit":{"context":123456,"output":8192},"profiles":[{"name":"team-east","active":true,"context":123456},{"name":"team-west","active":false,"context":123456}]}),
            json!({"providerID":"other","id":"fallback","name":"Fallback","enabled":true,"limit":{"context":1000000,"output":4096}}),
        ];
        app.providers = vec![
            json!({"id":"acme","name":"Acme"}),
            json!({"id":"other","name":"Other"}),
        ];
        app.actions.models = Some(crate::cycle::decode(
            &json!({"recent":[
                {"providerID":"acme","modelID":"canonical","profile":"team-west"},
                {"providerID":"acme","modelID":"canonical","profile":"team-east"},
            ]}),
            None,
        ));
        app.modal = Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: Stage::List,
        };
        app
    }

    fn picker_buffer(app: &App, size: (usize, usize)) -> ratatui::buffer::Buffer {
        let frame = crate::view::frame(app, size);
        let (width, height) = (size.0 as u16, size.1 as u16);
        let mut display =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        display
            .draw(|target| crate::terminal::render_screen(target, &frame, false))
            .unwrap();
        display.backend().buffer().clone()
    }

    #[test]
    fn named_profiles_show_context_when_default_route_is_disabled() {
        let mut app = routed_picker();
        let model = json!({"providerID":"anthropic","id":"claude-haiku-5-5", "name":"Claude Haiku 5.5", "enabled":false,
            "limit":{"context":1000000,"output":128000},
            "profiles":[{"name":"Personal","active":true,"context":1000000},{"name":"Work","active":false,"context":1000000}]});
        app.models = vec![model.clone()];
        app.providers = vec![json!({"id":"anthropic","name":"Anthropic"})];
        let text = rendered_picker(&app, (110, 28)).join("\n");
        assert!(text.contains("1M"), "{text}");
        app.modal = Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: Stage::Profile(model.clone()),
        };
        let text = rendered_picker(&app, (110, 28)).join("\n");
        assert!(
            text.contains("1M · Personal") && text.contains("1M · Work"),
            "{text}"
        );
        let mut mixed = model.clone();
        mixed["profiles"][1]["context"] = json!(200000);
        assert_eq!(context_window(&mixed, None), "Varies");
        assert_eq!(context_window(&mixed, Some("Personal")), "1M");
        assert_eq!(context_window(&mixed, Some("Work")), "200K");
        mixed["profiles"][1]
            .as_object_mut()
            .unwrap()
            .remove("context");
        assert_eq!(context_window(&mixed, None), "Unavailable");
        assert_eq!(context_window(&mixed, Some("Work")), "Unavailable");
        mixed["profiles"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"name":"Unknown","active":false}));
        mixed["profiles"][2]["context"] = json!(200000);
        assert_eq!(context_window(&mixed, None), "Varies");
    }

    #[test]
    fn profile_limits_only_tolerate_old_server_unknown_operation() {
        let rejection = |name: &str, code: &str| ycoding_client::Error::Server {
            type_name: name.into(),
            payload: crate::wire::encode(json!({"code":code,"message":"synthetic"})),
        };
        assert!(
            profile_limits_result(Err(rejection(
                "ycoding.v5.ConnectorError",
                "unknown_operation"
            )))
            .unwrap()
            .is_empty()
        );
        assert!(
            profile_limits_result(Err(rejection(
                "ycoding.v5.ConnectorError",
                "internal_error"
            )))
            .is_err()
        );
        assert!(profile_limits_result(Err(rejection("other.Error", "unknown_operation"))).is_err());
        assert!(profile_limits_result(Ok(crate::wire::encode(json!({"data":"bad"})))).is_err());
    }

    fn rendered_picker(app: &App, size: (usize, usize)) -> Vec<String> {
        let buffer = picker_buffer(app, size);
        (0..size.1 as u16)
            .map(|row| {
                (0..size.0 as u16)
                    .map(|col| buffer.cell((col, row)).unwrap().symbol())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn observed_antigravity_capacity_renders_only_for_matching_selection() {
        let mut app = routed_picker();
        let selected = json!({"providerID":"antigravity","id":"fixture","variant":"low"});
        app.id = Some("ses_fixture".into());
        app.models = vec![
            json!({"providerID":"antigravity","id":"fixture","name":"Fixture","enabled":true,"agy":true}),
            json!({"providerID":"antigravity","id":"other","name":"Other fixture","enabled":true,"agy":true}),
        ];
        app.preferred_models
            .insert(app.id.clone(), selected.clone());
        app.actions.models = Some(crate::cycle::decode(
            &json!({"recent":[{"providerID":"antigravity","modelID":"fixture"}]}),
            None,
        ));
        assert!(!rendered_picker(&app, (110, 28)).join("\n").contains("321K"));
        app.diagnostics = Some(json!({"model":selected,"context":{"limit":321000}}));
        let text = rendered_picker(&app, (110, 28)).join("\n");
        assert!(text.contains("Fixture") && text.contains("321K"), "{text}");
        assert_eq!(text.matches("321K").count(), 1, "{text}");
        app.preferred_models.insert(
            app.id.clone(),
            json!({"providerID":"antigravity","id":"fixture","variant":"high"}),
        );
        assert!(!rendered_picker(&app, (110, 28)).join("\n").contains("321K"));
    }

    #[test]
    fn catalog_orders_releases_within_providers_without_changing_recent_or_search() {
        let models = vec![
            json!({"providerID":"p","id":"old","name":"Alpha old","enabled":true,"time":{"released":100}}),
            json!({"providerID":"p","id":"new","name":"Zulu new","enabled":true,"time":{"released":300}}),
            json!({"providerID":"p","id":"older","name":"Aardvark older","enabled":true,"time":{"released":50}}),
            json!({"providerID":"p","id":"tie-b","name":"Tie B","enabled":true,"time":{"released":200}}),
            json!({"providerID":"p","id":"tie-c","name":"Tie C","enabled":true,"time":{"released":200}}),
            json!({"providerID":"p","id":"tie-a","name":"Tie A","enabled":true,"time":{"released":200}}),
            json!({"providerID":"p","id":"missing","name":"Missing","enabled":true}),
            json!({"providerID":"p","id":"zero","name":"Zero","enabled":true,"time":{"released":0}}),
            json!({"providerID":"q","id":"other","name":"Other","enabled":true,"time":{"released":400}}),
        ];
        let providers = vec![
            json!({"id":"p","name":"Provider P"}),
            json!({"id":"q","name":"Provider Q"}),
        ];
        let preference = crate::cycle::decode(
            &json!({"recent":[{"providerID":"p","modelID":"old"},{"providerID":"q","modelID":"other"}],"favorite":[{"providerID":"p","modelID":"tie-b"}]}),
            None,
        );
        let rows = options(&models, &Stage::List, "", Some(&preference), &providers);
        let ids = rows
            .iter()
            .map(|row| match &row.pick {
                Pick::Model(model) => model["id"].as_str().unwrap(),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "old", "other", "tie-b", "new", "tie-a", "tie-c", "older", "missing", "zero"
            ]
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.category.as_str())
                .collect::<Vec<_>>(),
            [
                "Recent",
                "Recent",
                "Favorites",
                "Provider P",
                "Provider P",
                "Provider P",
                "Provider P",
                "Provider P",
                "Provider P"
            ]
        );
        let search = options(&models, &Stage::List, "zulu", Some(&preference), &providers);
        assert_eq!(search.len(), 1);
        assert!(matches!(&search[0].pick, Pick::Model(model) if model["id"] == "new"));
        let mut app = routed_picker();
        app.models = models;
        app.providers = providers;
        app.actions.models = Some(preference);
        if let Modal::Models { selected, .. } = &mut app.modal {
            *selected = 3;
        }
        let picker = dialog_state(&app, (120, 48)).unwrap();
        assert_eq!(picker.options[picker.select.selected].title, "Zulu new");
    }

    #[test]
    fn catalog_shows_one_model_across_recent_favorites_all_and_search() {
        let size = (120, 48);
        let mut app = routed_picker();
        let rows = rendered_picker(&app, size);
        let recent = rows.iter().position(|row| row.trim() == "Recent").unwrap();
        let all = rows
            .iter()
            .position(|row| row.trim() == "All Models")
            .unwrap();
        let canonical = rows
            .iter()
            .position(|row| row.contains("Canonical"))
            .unwrap();
        assert!(recent < canonical && canonical < all, "{rows:?}");
        assert_eq!(
            rows.iter().filter(|row| row.contains("Canonical")).count(),
            1
        );
        assert!(
            !rows
                .iter()
                .any(|row| row.contains("team-east") || row.contains("team-west"))
        );

        app.press(Key::Paste("canonical".into()), size);
        let rows = rendered_picker(&app, size);
        assert_eq!(
            rows.iter().filter(|row| row.contains("Canonical")).count(),
            1
        );
        app.press(Key::Enter, size);
        let rows = rendered_picker(&app, size);
        assert!(rows.iter().any(|row| row.contains("Select profile")));
        assert!(rows.iter().any(|row| row.contains("team-west")));
        assert!(!app.preferred_models.contains_key(&app.id));
        app.press(Key::Paste("team-east".into()), size);
        app.press(Key::Enter, size);
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"acme","id":"canonical","profile":"team-east"})
        );
    }

    #[test]
    fn open_profile_and_variant_pickers_follow_the_current_model_catalog() {
        let size = (110, 32);
        let mut app = routed_picker();
        app.press(Key::Paste("canonical".into()), size);
        app.press(Key::Enter, size);
        assert!(rendered_picker(&app, size).join("\n").contains("team-west"));

        app.models[0]["profiles"] = json!([{"name":"new-team","active":true,"variants":["low"]}]);
        let rows = rendered_picker(&app, size).join("\n");
        assert!(
            rows.contains("new-team") && !rows.contains("team-west"),
            "{rows}"
        );
        app.press(Key::Paste("new-team".into()), size);
        app.press(Key::Enter, size);
        assert!(
            rendered_picker(&app, size)
                .join("\n")
                .contains("Select variant")
        );

        app.models[0]["profiles"][0]["variants"] = json!(["high"]);
        let rows = rendered_picker(&app, size);
        assert!(rows.iter().any(|row| row.trim() == "high"));
        assert!(!rows.iter().any(|row| row.trim() == "low"));
        app.models.remove(0);
        app.press(Key::Enter, size);
        assert!(matches!(app.modal, Modal::Models { .. }));
        assert!(!app.preferred_models.contains_key(&app.id));
    }

    #[test]
    fn first_stage_model_rows_keep_context_and_full_width_mouse_targets() {
        for size in [(120, 42), (36, 12)] {
            let mut app = routed_picker();
            let rows = rendered_picker(&app, size);
            let (row, rendered) = rows
                .iter()
                .enumerate()
                .find(|(_, row)| row.contains("Canon"))
                .unwrap();
            assert!(rendered.contains("123K"));
            assert!(!rendered.contains("provider default") && !rendered.contains("team-"));
            let panel = panel(&app, size).unwrap();
            let right = panel.x + panel.width - 1 - crate::dialog::INSET_RIGHT;
            let buffer = picker_buffer(&app, size);
            let active = buffer.cell((panel.x as u16, row as u16)).unwrap().bg;
            assert!(
                (panel.x..panel.x + panel.width)
                    .all(|col| { buffer.cell((col as u16, row as u16)).unwrap().bg == active })
            );
            assert_eq!(hit(&app, size, row, right), Some(0));
            app.press(Key::Click { col: right, row }, size);
            assert!(matches!(
                &app.modal,
                Modal::Models {
                    stage: Stage::Profile(_),
                    ..
                }
            ));
        }
    }

    #[test]
    fn catalog_identity_keeps_real_service_variants_distinct() {
        let models = ["base", "fast", "flex", "pro"]
            .map(|id| json!({"providerID":"p","id":id,"name":"Same title","enabled":true}));
        let rows = options(&models, &Stage::List, "same", None, &[]);
        assert_eq!(rows.len(), 4);
        assert!(
            ["base", "fast", "flex", "pro"]
                .iter()
                .all(|id| rows.iter().any(|row| row.title.ends_with(id)))
        );
        let named = json!({"providerID":"p","id":"m","enabled":false,"profiles":[{"name":"only","active":true}]});
        assert_eq!(
            choose_catalog_model(named.clone(), &Value::Null, None)
                .ok()
                .unwrap()["profile"],
            "only"
        );
        let stale = json!({"providerID":"p","id":"m","profile":"missing"});
        assert!(matches!(
            choose_catalog_model(named, &stale, None),
            Err(Stage::Profile(_))
        ));
        let default_only = json!({"providerID":"p","id":"another","enabled":true});
        assert!(matches!(
            choose_catalog_model(default_only, &stale, None),
            Err(Stage::Profile(_))
        ));
    }

    #[test]
    fn model_picker_keeps_the_session_visible_around_a_scrolled_dialog() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.models = (0..100).map(|index| json!({"providerID":"fixture","id":format!("model-{index:03}"),"enabled":true})).collect();
        app.transcript.info =
            json!({"title":"Working session","model":{"providerID":"fixture","id":"model-000"}});
        app.modal = crate::session::Modal::Models {
            selected: 80,
            filter: crate::terminal::Editor::default(),
            stage: Stage::List,
        };
        let frame = crate::view::frame(&app, (120, 40));
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.text.find("Select model").map(|col| (row, col)))
            .expect("model dialog title");
        assert!(row > 2 && col > 5, "dialog is not centered: ({row}, {col})");
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("model-080")),
            "selected model is not visible"
        );
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Working session")),
            "session backdrop is missing"
        );
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.text.find("model-080").map(|col| (row, col)))
            .unwrap();
        assert_eq!(hit(&app, (120, 40), row, col), Some(80));
        assert_eq!(hit(&app, (120, 40), row, 0), None);
        for small in [(60, 20), (40, 8)] {
            let frame = crate::view::frame(&app, small);
            let (row, col) = frame
                .lines
                .iter()
                .enumerate()
                .find_map(|(row, line)| line.text.find("model-080").map(|col| (row, col)))
                .unwrap_or_else(|| {
                    panic!("selected model is clipped at {small:?}: {:?}", frame.lines)
                });
            assert_eq!(hit(&app, small, row, col), Some(80));
        }
    }

    #[test]
    fn searched_models_group_family_and_sort_numeric_versions() {
        let models = vec![
            json!({"providerID":"b","id":"sol-6.2-pro","name":"Sol 6.2 Pro","family":"Sol","enabled":true}),
            json!({"providerID":"a","id":"sol-6.10","name":"Sol 6.10","family":"Sol","enabled":true}),
            json!({"providerID":"a","id":"sol-6.10-fast","name":"Sol 6.10 Fast","family":"Sol","enabled":true}),
            json!({"providerID":"a","id":"sol-6.2","name":"Sol 6.2","family":"Sol","enabled":true}),
        ];
        let rows = options(&models, &Stage::List, "sol", None, &[]);
        let names = rows
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec!["Sol 6.10", "Sol 6.10 Fast", "Sol 6.2", "Sol 6.2 Pro"]
        );
        assert!(rows.iter().all(|row| row.description.is_some()));
        let mut more = models.clone();
        more.push(json!({"providerID":"a","id":"nova-6.3","name":"Nova 6.3","family":"Nova","enabled":true}));
        more.push(json!({"providerID":"b","id":"sol-6.10","name":"Sol 6.10","family":"Sol","enabled":true}));
        let rows = options(&more, &Stage::List, "6", None, &[]);
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Nova 6.3",
                "Sol 6.10",
                "Sol 6.10",
                "Sol 6.10 Fast",
                "Sol 6.2",
                "Sol 6.2 Pro"
            ]
        );
        assert_ne!(rows[1].description, rows[2].description);
        let mut app = routed_picker();
        app.models = more;
        app.providers = vec![
            json!({"id":"a","name":"Alpha"}),
            json!({"id":"b","name":"Beta"}),
        ];
        app.press(Key::Paste("sol".into()), (120, 40));
        let frame = crate::view::frame(&app, (120, 40));
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("Sol 6.10 Fast"))
            .unwrap();
        let title_col = line.text.find("Sol 6.10 Fast").unwrap();
        let provider_col = line.text.find("Alpha").unwrap();
        let buffer = picker_buffer(&app, (120, 40));
        assert_ne!(
            buffer.cell((title_col as u16, row as u16)).unwrap().fg,
            buffer.cell((provider_col as u16, row as u16)).unwrap().fg
        );
    }

    #[test]
    fn variant_picker_renders_checked_and_focused_rows_independently() {
        let mut app = routed_picker();
        let model =
            json!({"providerID":"p","id":"m","enabled":true,"variants":["low","medium","high"]});
        app.models = vec![model.clone()];
        app.transcript.info["model"] = json!({"providerID":"p","id":"m","variant":"low"});
        app.modal = Modal::Models {
            selected: 1,
            filter: Editor::default(),
            stage: Stage::Variant(model, None),
        };
        let size = (100, 30);
        let rows = rendered_picker(&app, size);
        let locate = |name: &str| {
            rows.iter()
                .enumerate()
                .find_map(|(row, text)| {
                    (text.trim().trim_start_matches('✓').trim_start() == name)
                        .then(|| (row, text.find(name).unwrap()))
                })
                .unwrap()
        };
        let (low_row, low_col) = locate("low");
        let (medium_row, medium_col) = locate("medium");
        let (high_row, high_col) = locate("high");
        let buffer = picker_buffer(&app, size);
        let check_col = rows[low_row].find('✓').expect("checked variant visible");
        assert_eq!(
            buffer.cell((check_col as u16, low_row as u16)).unwrap().fg,
            ratatui::style::Color::Rgb(103, 215, 164)
        );
        assert!(!rows[medium_row].contains('✓'));
        assert_eq!(
            buffer.cell((low_col as u16, low_row as u16)).unwrap().fg,
            buffer.cell((high_col as u16, high_row as u16)).unwrap().fg
        );
        assert_ne!(
            buffer
                .cell((medium_col as u16, medium_row as u16))
                .unwrap()
                .bg,
            buffer.cell((low_col as u16, low_row as u16)).unwrap().bg
        );
    }

    #[test]
    fn variant_picker_effort_search_and_compact_hit_match_rendered_rows() {
        let mut app = routed_picker();
        let model = json!({"providerID":"antigravity","id":"m","enabled":false,"variants":[{"id":"low"},{"id":"high"}]});
        app.models = vec![model.clone()];
        app.modal = Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: Stage::Variant(model, None),
        };
        app.actions.models = None;
        app.press(Key::Paste("low".into()), (100, 30));
        let compact = (40, 8);
        let mut compact_hit = None;
        for size in [(100, 30), compact] {
            let rows = rendered_picker(&app, size);
            assert!(!rows.iter().any(|row| row.contains("high")));
            let (row, col) = rows
                .iter()
                .enumerate()
                .rev()
                .find_map(|(row, text)| text.find("low").map(|col| (row, col)))
                .expect("effort match visible");
            assert_eq!(hit(&app, size, row, col), Some(0));
            if size == compact {
                compact_hit = Some((row, col));
            }
        }
        let (row, col) = compact_hit.unwrap();
        app.press(Key::Click { row, col }, compact);
        assert_eq!(app.preferred_models[&app.id]["variant"], "low");
    }

    #[test]
    fn variant_picker_shows_only_offered_efforts_and_actions() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        let model = json!({"providerID":"p","id":"m","enabled":true,"variants":["low","medium","high","xhigh"]});
        app.models = vec![model.clone()];
        app.transcript.info["model"] =
            json!({"providerID":"p","id":"m","variant":"low","name":"extra"});
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: crate::terminal::Editor::default(),
            stage: Stage::Variant(model, None),
        };
        let panel = panel(&app, (100, 30)).unwrap();
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Search")
                && text.contains("✓")
                && text.contains("low")
                && text.contains("xhigh"),
            "{text}"
        );
        assert!(
            text.contains("Clear selection") && text.contains("cycle"),
            "{text}"
        );
        assert!(
            !text.contains("Unavailable")
                && !text.contains("provider default")
                && !text.contains("Default"),
            "{text}"
        );
        app.actions.models = Some(crate::cycle::Preference::default());
        app.press(crate::terminal::Key::Ctrl('t'), (100, 30));
        assert_eq!(app.preferred_models[&app.id]["variant"], "medium");
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: crate::terminal::Editor::default(),
            stage: Stage::Variant(app.models[0].clone(), None),
        };
        app.press(crate::terminal::Key::Ctrl('u'), (100, 30));
        assert!(app.preferred_models[&app.id].get("variant").is_none());
        app.models[0]["variants"] = json!([]);
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: crate::terminal::Editor::default(),
            stage: Stage::Variant(model_ref(&app.models[0]), None),
        };
        app.press(crate::terminal::Key::Ctrl('t'), (100, 30));
        assert!(matches!(app.modal, crate::session::Modal::Models { .. }));
    }

    #[test]
    fn picker_search_and_profile_variant_steps_stay_visible() {
        use crate::terminal::{Editor, Key};
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.models = vec![
            json!({"providerID":"p","id":"model","enabled":true,"profiles":[{"name":"team","variants":["fast"]}]}),
        ];
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: Stage::List,
        };
        let _ = app.press(Key::Char('m'), (100, 30));
        assert!(
            crate::view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("model p"))
        );
        let _ = app.press(Key::Enter, (100, 30));
        assert!(
            crate::view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("Select profile"))
        );
        let profile_frame = crate::view::frame(&app, (100, 30));
        let (row, col) = profile_frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.text.find("team").map(|col| (row, col)))
            .unwrap();
        let _ = app.press(Key::Click { row, col: 0 }, (100, 30));
        assert!(
            crate::view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("Select profile"))
        );
        let _ = app.press(Key::Click { row, col }, (100, 30));
        let frame = crate::view::frame(&app, (100, 30));
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Select variant"))
        );
        assert!(frame.lines.iter().any(|line| line.text.contains("fast")));
    }

    #[test]
    fn profile_without_variants_does_not_offer_default_provider_variants() {
        let model =
            json!({"providerID":"p","id":"m","variants":["fast"],"profiles":[{"name":"team"}]});
        let stage = Stage::Variant(model_ref(&model), Some("team".into()));
        let rows = options(&[model], &stage, "", None, &[]);
        assert!(rows.is_empty());
    }

    #[test]
    fn connected_integration_filters_to_canonical_provider_with_available_models() {
        let providers = vec![
            json!({"id":"stale","integrationID":"connected","name":"Shared"}),
            json!({"id":"current","integrationID":"connected","name":"Shared"}),
            json!({"id":"other","integrationID":"unrelated","name":"Shared"}),
        ];
        let models = vec![
            json!({"id":"same","providerID":"other","name":"Other account","enabled":true}),
            json!({"id":"old","providerID":"stale","name":"Deprecated","status":"deprecated","enabled":true}),
            json!({"id":"same","providerID":"current","name":"Expected account","enabled":true,
                "profiles":[{"name":"work","active":true},{"name":"personal","active":true}]}),
        ];
        assert_eq!(
            provider_for_integration(&providers, &models, "connected"),
            Some("current")
        );
        let stage = Stage::Provider {
            integration: "connected".to_owned(),
            serial: 1,
            loading: false,
        };
        let rows = options(&models, &stage, "", None, &providers);
        assert!(!rows.is_empty());
        let model = rows
            .iter()
            .find_map(|row| match &row.pick {
                Pick::Model(model) => Some(model.clone()),
                _ => None,
            })
            .unwrap();
        let profiles = options(&models, &Stage::Profile(model), "", None, &providers);
        let names = profiles
            .iter()
            .filter_map(|row| match &row.pick {
                Pick::Profile(model, Some(name)) if model["providerID"] == "current" => {
                    Some(name.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["work", "personal"]);
        assert!(rows.iter().all(|row| {
            row.pick
                .route(&stage)
                .is_some_and(|(model, _)| model["providerID"] == "current")
        }));
        assert!(
            !options(&models, &stage, "Other account", None, &providers)
                .iter()
                .any(|row| row.title.contains("Other"))
        );
    }

    #[test]
    fn model_search_matches_noncontiguous_characters() {
        let models =
            vec![json!({"providerID":"acme","id":"model-a","name":"Victor Canon","enabled":true})];
        let rows = options(&models, &Stage::List, "vcn", None, &[]);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].title.contains("Victor Canon"));
    }

    #[test]
    fn antigravity_models_show_discovered_context_window_without_session_diagnostics() {
        let mut app = routed_picker();
        app.id = None;
        app.diagnostics = None;
        app.actions.models = None;
        app.models = vec![
            json!({"providerID":"antigravity","id":"gemini-4-neon","name":"Gemini 4 Neon","enabled":false,"variants":["low","high"],"limit":{"context":1048576,"output":0}}),
            json!({"providerID":"antigravity","id":"claude-opus-5-5","name":"Claude Opus 5.5","enabled":true,"variants":[],"limit":{"context":200000,"output":0}}),
        ];
        app.providers = vec![json!({"id":"antigravity","name":"Antigravity"})];
        let text = rendered_picker(&app, (110, 28)).join("\n");
        assert!(
            text.contains("Gemini 4 Neon") && text.contains("1M"),
            "{text}"
        );
        assert!(
            text.contains("Claude Opus 5.5") && text.contains("200K"),
            "{text}"
        );
    }

    #[compio::test]
    async fn profile_limits_uses_catalog_timeout_not_read_timeout() {
        assert_eq!(PROFILE_LIMITS_TIMEOUT, CATALOG_TIMEOUT);
        assert!(PROFILE_LIMITS_TIMEOUT > crate::wire::READ_TIMEOUT);

        let limits = call_profile_limits(async {
            Ok(crate::wire::encode(json!({
                "data": [{
                    "providerID": "acme",
                    "modelID": "model-a",
                    "profile": "team",
                    "context": 200_000,
                }]
            })))
        })
        .await
        .expect("model.profileLimits should decode valid limits");
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0]["profile"], "team");

        let error = call_profile_limits_with_timeout(
            std::future::pending(),
            std::time::Duration::from_millis(25),
        )
        .await
        .expect_err("stalled model.profileLimits must time out");
        assert_eq!(error.to_string(), "model.profileLimits timed out");
    }

    fn speed_catalog() -> Vec<Value> {
        vec![
            json!({"providerID":"openai","id":"sol","name":"Sol","enabled":true,"time":{"released":2},"variants":[{"id":"high"}]}),
            json!({"providerID":"openai","id":"sol-fast","name":"Sol Fast","enabled":true,"time":{"released":2},"variants":[{"id":"low"}],"speed":{"base":"sol","tier":"fast"}}),
            json!({"providerID":"openai","id":"sol-ultrafast","name":"Sol Ultrafast","enabled":false,"time":{"released":2},"variants":[],"speed":{"base":"sol","tier":"ultrafast"}}),
            json!({"providerID":"openai","id":"terra","name":"Terra","enabled":true,"time":{"released":1}}),
            json!({"providerID":"openai","id":"plain-fast","name":"Plain Fast","enabled":true,"time":{"released":1}}),
            json!({"providerID":"openai","id":"orphan-x","name":"Orphan","enabled":true,"time":{"released":1},"speed":{"base":"gone","tier":"fast"}}),
        ]
    }

    fn titles(rows: &[OptionRow]) -> Vec<String> {
        rows.iter().map(|row| row.title.clone()).collect()
    }

    #[test]
    fn one_base_row_hides_only_metadata_grouped_speed_rows() {
        let models = speed_catalog();
        let providers = [json!({"id":"openai","name":"OpenAI"})];
        let rows = options(&models, &Stage::List, "", None, &providers);
        assert_eq!(
            titles(&rows),
            [
                "OpenAI/Sol",
                "OpenAI/Orphan",
                "OpenAI/Plain Fast",
                "OpenAI/Terra"
            ]
        );
    }

    #[test]
    fn speed_stage_offers_only_genuinely_selectable_tiers_and_selects_that_exact_model() {
        let models = speed_catalog();
        let base = models[0].clone();
        let stage = speed_stage(&models, &base).unwrap();
        assert_eq!(title(&stage, &models, &[]), "Select speed");
        let rows = options(&models, &stage, "", None, &[]);
        assert_eq!(titles(&rows), ["Standard", "Fast"]);
        let Pick::Model(fast) = &rows[1].pick else {
            panic!("speed rows pick models")
        };
        assert_eq!(fast["id"], "sol-fast");
        let selected = choose_catalog_model(fast.clone(), &Value::Null, None).unwrap_err();
        assert!(matches!(selected, Stage::Variant(..)));
        assert!(speed_stage(&models, &models[3]).is_none());
        assert!(speed_stage(&models, &models[1]).is_none());
    }

    #[test]
    fn speed_picker_panel_renders_base_row_and_selectable_speed_tiers() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_speed".into()),
        );
        app.providers = vec![json!({"id":"openai","name":"OpenAI"})];
        app.models = speed_catalog();
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: Stage::List,
        };
        let size = (110, 50);

        let list_panel = panel(&app, size).expect("list panel");
        let list_text = list_panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(list_text.contains("Sol"), "{list_text}");
        assert!(!list_text.contains("Sol Fast"), "{list_text}");
        assert!(!list_text.contains("Sol Ultrafast"), "{list_text}");

        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: speed_stage(&app.models, &app.models[0]).unwrap(),
        };
        let speed_panel = panel(&app, size).expect("speed panel");
        let speed_text = speed_panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(speed_text.contains("Select speed"), "{speed_text}");
        assert!(speed_text.contains("Standard"), "{speed_text}");
        assert!(speed_text.contains("Fast"), "{speed_text}");
        assert!(!speed_text.contains("Ultrafast"), "{speed_text}");
    }
}
