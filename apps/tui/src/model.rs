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
    Custom(Box<Custom>),
}

#[derive(Default)]
pub(crate) struct Custom {
    pub provider: crate::composer_editor::Editor,
    pub model: crate::composer_editor::Editor,
    pub focus: usize,
    pub waiting: bool,
    pub refusal: Option<String>,
}

pub(crate) fn configured(providers: &[Value]) -> Vec<(String, String)> {
    providers
        .iter()
        .flat_map(|provider| {
            let name = provider["id"].as_str().unwrap_or_default();
            provider["configured"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |id| Some((name.to_owned(), id.as_str()?.to_owned())))
        })
        .collect()
}

const CUSTOM: &str = "Custom model";

fn model_ref(model: &Value) -> Value {
    json!({"providerID":model["providerID"], "id":model["id"]})
}

impl Stage {
    fn model<'a>(&self, models: &'a [Value]) -> Option<&'a Value> {
        let (Self::Profile(target) | Self::Variant(target, _)) = self else {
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

const SPEEDS: [(&str, &str); 3] = [
    ("standard", "Standard"),
    ("fast", "Fast"),
    ("ultrafast", "Ultrafast"),
];

fn speed_of(model: &Value) -> Option<(&str, usize)> {
    let tier = field(&model["speed"], "tier")?;
    Some((
        field(&model["speed"], "base")?,
        SPEEDS
            .iter()
            .position(|(name, _)| *name == tier && tier != "standard")?,
    ))
}

pub(crate) fn speed_tier(model: &Value) -> Option<&'static str> {
    speed_of(model).map(|(_, tier)| SPEEDS[tier].0)
}

pub(crate) fn speed_family(model: &Value) -> Option<(&str, &str)> {
    Some((
        field(model, "providerID")?,
        speed_of(model)
            .map(|(base, _)| base)
            .or_else(|| field(model, "id"))?,
    ))
}

pub(crate) fn display_name<'a>(model: &'a Value, models: &'a [Value]) -> Option<&'a str> {
    let name = field(model, "name");
    let Some((base, tier)) = speed_of(model) else {
        return name;
    };
    if let Some(name) = models
        .iter()
        .find(|entry| {
            entry["providerID"] == model["providerID"]
                && entry["id"] == base
                && speed_of(entry).is_none()
        })
        .and_then(|entry| field(entry, "name"))
    {
        return Some(name);
    }
    let name = name.unwrap_or(base);
    let label = SPEEDS[tier].1;
    Some(
        name.split_at_checked(name.len().saturating_sub(label.len()))
            .and_then(|(prefix, suffix)| {
                (suffix.eq_ignore_ascii_case(label) && prefix.ends_with([' ', '-', '–', '—', ':']))
                    .then(|| prefix.trim_end_matches([' ', '-', '–', '—', ':']))
                    .filter(|prefix| !prefix.is_empty())
            })
            .unwrap_or(name),
    )
}

fn speed_rows<'a>(models: &'a [Value], family: (&str, &str)) -> Vec<(&'static str, &'a Value)> {
    SPEEDS
        .into_iter()
        .enumerate()
        .filter_map(|(tier, (_, label))| {
            models
                .iter()
                .find(|model| {
                    speed_family(model) == Some(family)
                        && speed_of(model).map_or(0, |(_, tier)| tier) == tier
                        && selectable(model)
                })
                .map(|model| (label, model))
        })
        .collect()
}

pub(crate) fn speed_stage(
    models: &[Value],
    model: &Value,
    current: &Value,
) -> Option<(Stage, usize)> {
    let (provider, base) = speed_family(model)?;
    let rows = speed_rows(models, (provider, base));
    (rows.len() > 1).then(|| {
        let selected = rows
            .iter()
            .position(|(_, route)| {
                route["providerID"] == current["providerID"] && route["id"] == current["id"]
            })
            .unwrap_or_default();
        (
            Stage::Speed(json!({"providerID":provider,"id":base})),
            selected,
        )
    })
}

pub(crate) enum Pick {
    Model(Value),
    Profile(Value, Option<String>),
    Selection(Value),
    Custom,
}

pub(crate) fn is_antigravity(model: &Value) -> bool {
    model["providerID"] == "antigravity" && model["id"] != "headless"
}

pub(crate) fn is_antigravity_cli(model: &Value) -> bool {
    is_antigravity(model) && model["package"].as_str() == Some("antigravity-acp")
}

struct Picker {
    select: crate::dialog::Select,
    options: Vec<crate::dialog::SelectOption>,
    view: crate::dialog::View,
    checked: Vec<usize>,
    viewport: usize,
    list_size: (usize, usize),
    preview: Option<(String, String, String)>,
}

fn picker_width(size: (usize, usize)) -> usize {
    crate::dialog::bounded_width(size.0, crate::dialog::PANEL_WIDTH)
}

fn dialog_state(app: &crate::session::App, screen: (usize, usize)) -> Option<Picker> {
    let crate::session::Modal::Models {
        selected,
        filter,
        stage,
    } = &app.modal
    else {
        return None;
    };
    let size = crate::atelier::page_body(screen, 0);
    let compact = size.1 < 16;
    let query = filter.text();
    let choices = list_options(
        &app.models,
        stage,
        &query,
        app.actions.models.as_ref(),
        &app.providers,
    );
    let selected = (*selected).min(choices.len().saturating_sub(1));
    let grouped = !compact && query.trim().is_empty();
    let inspect = screen.0 >= 136
        && !compact
        && choices
            .get(selected)
            .is_some_and(|choice| matches!(choice.pick, Pick::Model(_)));
    let list_width = if inspect { size.0 * 2 / 3 + 2 } else { size.0 };
    let header = if compact {
        2
    } else {
        crate::dialog::LIST_TOP + 1
    };
    let rows = crate::dialog::bounded_height(size.1, size.1).saturating_sub(header);
    let list_size = (list_width, (rows + 6) * 2);
    let width = picker_width(list_size);
    let first_catalog = choices.iter().position(|choice| choice.catalog);
    let mut checked = Vec::new();
    let mut preview = None;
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
            if index == selected
                && inspect
                && let Pick::Model(model) = &choice.pick
            {
                preview = Some((
                    match field(model, "providerID") {
                        Some("grok") => "Grok".into(),
                        other => other.unwrap_or_default().to_owned(),
                    },
                    field(model, "id").unwrap_or_default().to_owned(),
                    context_window(model, None),
                ));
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
                Pick::Selection(value) if value.is_null() => crate::target::is_auto(app),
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
                current: false,
            }
        })
        .collect::<Vec<_>>();
    let mut view = crate::dialog::View::new(&options, "");
    if !compact
        && query.trim().is_empty()
        && let Some(first) = first_catalog
    {
        view.section_before(first, "All Models");
    }
    let viewport = if matches!(stage, Stage::Variant(..)) {
        crate::history::variant_viewport(size, &view)
    } else {
        crate::dialog::dialog_viewport(list_size, &view).min(rows)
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
        preview,
        viewport,
        list_size,
    })
}

pub(crate) fn panel(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<crate::dialog::Panel> {
    layout(app, size).map(|(panel, _)| panel)
}

fn layout(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<(crate::dialog::Panel, Option<Picker>)> {
    let (x, y, width, height) = crate::atelier::page_geometry(size);
    let body = (width, height);
    let (mut panel, picker) = if let crate::session::Modal::Models {
        stage: Stage::Custom(custom),
        ..
    } = &app.modal
    {
        (custom_panel(custom, &app.providers, body), None)
    } else {
        let picker = dialog_state(app, size)?;
        (render_picker(app, body, &picker)?, Some(picker))
    };
    panel.lines.truncate(height);
    panel.x += x;
    panel.y += y;
    panel.cursor = panel
        .cursor
        .and_then(|(col, row)| (col < width && row < height).then_some((x + col, y + row)));
    Some((panel, picker))
}

fn custom_panel(
    custom: &Custom,
    providers: &[Value],
    size: (usize, usize),
) -> crate::dialog::Panel {
    use crate::dialog::{PANEL, SUBDUED, TEXT, style};
    let (x, _, width, _) = crate::dialog::palette_geometry(size);
    let content = width.saturating_sub(6).max(1);
    let row = |text: &str, ink, bold| {
        crate::dialog::row(
            width,
            vec![(
                3,
                crate::terminal::trim_cells(text, content),
                style(ink, PANEL, bold),
            )],
        )
    };
    let field = |label: &str, editor: &crate::composer_editor::Editor, focused: bool| {
        let cursor = if focused { "▏" } else { "" };
        format!("{label}: {}{cursor}", crate::terminal::safe(&editor.text()))
    };
    let mut lines = vec![
        row(CUSTOM, TEXT, true),
        row(
            &field("Provider ID", &custom.provider, custom.focus == 0),
            TEXT,
            false,
        ),
        row(
            &field("Model ID", &custom.model, custom.focus == 1),
            TEXT,
            false,
        ),
    ];
    let configured = configured(providers);
    if !configured.is_empty() {
        let shown = size.1.saturating_sub(12).clamp(1, 8);
        let first = custom.focus.saturating_sub(2 + shown - 1);
        lines.push(row("Configured in providers", SUBDUED, false));
        for (index, (provider, model)) in configured.iter().enumerate().skip(first).take(shown) {
            let focused = custom.focus == index + 2;
            let mark = if focused { "› " } else { "  " };
            lines.push(row(
                &crate::terminal::safe(&format!("{mark}{provider}/{model}")),
                TEXT,
                focused,
            ));
        }
        if configured.len() > first + shown {
            lines.push(row(
                &format!("and {} more", configured.len() - first - shown),
                SUBDUED,
                false,
            ));
        }
    }
    if custom.waiting {
        lines.push(row("Asking the runtime…", SUBDUED, false));
    }
    if let Some(refusal) = &custom.refusal {
        for text in crate::terminal::wrap(refusal, content).into_iter().take(4) {
            lines.push(row(&text, crate::chrome::ERROR, false));
        }
    }
    lines.push(row(
        "↑↓ choose · enter use model · esc close",
        SUBDUED,
        false,
    ));
    crate::dialog::Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .centered(size)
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
        preview,
        viewport,
        list_size,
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
    let mut heading = crate::terminal::safe(title(stage, &app.models, &app.providers));
    let room = picker_width(*list_size).saturating_sub(11);
    if let Some(id) = app.id.as_deref()
        && field(&app.transcript.info, "id").is_none_or(|owner| owner == id)
        && !crate::switcher::suppressed(app, id)
        && let Some(session) = crate::atelier::title_of(app)
        && crate::terminal::cell_width(&heading) + 5 < room
    {
        heading.push_str("  ·  ");
        heading.push_str(&session);
    }
    let mut panel = crate::dialog::select_panel(
        &crate::terminal::trim_cells(&heading, room),
        select,
        options,
        view,
        *list_size,
        crate::dialog::Layout::Dialog,
    );
    if size.1 < 16 {
        panel.lines = panel
            .lines
            .into_iter()
            .enumerate()
            .filter_map(|(index, line)| {
                (index == 2
                    || index == 5
                    || (crate::dialog::LIST_TOP..crate::dialog::LIST_TOP + viewport)
                        .contains(&index))
                .then_some(line)
            })
            .take(crate::dialog::bounded_height(size.1, size.1))
            .collect();
        panel.y = 0;
        panel.cursor = panel
            .cursor
            .map(|(column, _)| (column, 1))
            .filter(|_| size.1 >= 2);
    }
    if let Some((provider, id, context)) = preview
        && let Some(selected) = options.get(select.selected)
    {
        panel = panel.centered(size);
        panel.inspect(
            size,
            "MODEL DETAILS",
            &selected.title,
            &[
                ("PROVIDER", provider),
                ("MODEL ID", id),
                ("CONTEXT", context),
            ],
        );
    }
    Some(panel.centered(size))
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
        Stage::Custom(_) => CUSTOM,
    }
}

pub(crate) fn hit(
    app: &crate::session::App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    let (panel, picker) = layout(app, size)?;
    let picker = picker?;
    if !(panel.x..panel.x + picker_width(picker.list_size)).contains(&col) {
        return None;
    }
    let row = row.checked_sub(panel.y)?;
    if row >= panel.lines.len() {
        return None;
    }
    let size = crate::atelier::page_body(size, 0);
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
        if model["providerID"] == "grok" && model["id"] == "grok-4.7" {
            return "500K catalog · limit unknown".into();
        }
        return "Context window not provided".into();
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
    let context = if context == "Context window not provided" && budget < 18 {
        "—"
    } else {
        &context
    };
    if matches!(pick, Pick::Model(_)) {
        return if context == "Context window not provided" || context == "—" {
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
    catalog_reads(client, location, &crate::wire::Recovery::default()).await
}

pub(crate) async fn catalog_reads(
    client: &ycoding_client::Client,
    location: &ycoding_client::Location,
    recovery: &crate::wire::Recovery,
) -> std::io::Result<ProviderCatalog> {
    let read = |operation| async move {
        recovery.wait().await;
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
        let configured = result["configured"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .map(|data| (data, configured))
            .ok_or_else(|| std::io::Error::other("Invalid provider model catalog"))
    };
    let limits = async {
        if !client.has_matching_contract() {
            return Ok(Vec::new());
        }
        recovery.wait().await;
        call_profile_limits(client.call(
            "model.profileLimits",
            ycoding_client::Scope::Location(location.clone()),
            crate::wire::encode(json!({"query":{}})),
        ))
        .await
    };
    let ((mut models, configured), (mut providers, _), limits) =
        futures_util::try_join!(read("model.list"), read("provider.list"), limits)?;
    for model in &mut models {
        if model["providerID"] == "grok"
            && let Some(id) = field(model, "id")
            && field(model, "name").is_none_or(|name| crate::chrome::grok_name_is_stale(name, id))
        {
            model["name"] = Value::String(ycoding_schema::model::grok_display_name(id));
        }
    }
    for entry in &mut providers {
        let ids = configured
            .iter()
            .filter(|model| model["providerID"] == entry["id"])
            .map(|model| model["id"].clone())
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            entry["configured"] = Value::Array(ids);
        }
    }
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
    let mut families = std::collections::HashMap::new();
    let mut routes = std::collections::HashMap::new();
    for model in models.iter().filter(|model| {
        selectable(model)
            || is_antigravity(model)
                && model["status"] != "deprecated"
                && model["variants"]
                    .as_array()
                    .is_some_and(|variants| !variants.is_empty())
    }) {
        let (Some((provider, base)), Some(id)) = (speed_family(model), field(model, "id")) else {
            continue;
        };
        let std::collections::hash_map::Entry::Vacant(route) = routes.entry((provider, id)) else {
            continue;
        };
        route.insert(base);
        let tier = speed_of(model).map_or(0, |(_, tier)| tier);
        let entry = families.entry((provider, base)).or_insert((tier, model));
        if tier < entry.0 {
            *entry = (tier, model);
        }
    }
    let mut catalog = families
        .iter()
        .map(|(&(provider, id), &(_, model))| {
            let raw_name = display_name(model, models).unwrap_or(id);
            let name = if provider == "grok" && crate::chrome::grok_name_is_stale(raw_name, id) {
                std::borrow::Cow::Owned(ycoding_schema::model::grok_display_name(id))
            } else {
                std::borrow::Cow::Borrowed(raw_name)
            };
            (provider, id, name, model)
        })
        .collect::<Vec<_>>();
    let mut names = std::collections::HashMap::new();
    for (provider, _, name, _) in &catalog {
        *names
            .entry(((*provider).to_owned(), name.as_ref().to_owned()))
            .or_insert(0) += 1;
    }
    let model_title = |provider: &str, id: &str, name: &str| {
        if names
            .get(&(provider.to_owned(), name.to_owned()))
            .is_some_and(|count| *count > 1)
        {
            format!("{name} · {id}")
        } else {
            name.to_owned()
        }
    };
    catalog.sort_by(
        |(a_provider, a_id, a_name, a), (b_provider, b_id, b_name, b)| {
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
                .then_with(|| a_name.as_ref().cmp(b_name.as_ref()))
                .then_with(|| a_id.cmp(b_id))
        },
    );
    let mut rows = Vec::new();
    let mut shown = std::collections::HashSet::new();
    if !searching && let Some(preference) = preference {
        for (category, entries) in [
            ("Recent", &preference.recent),
            ("Favorites", &preference.favorite),
        ] {
            for entry in entries {
                let (Some(provider), Some(route)) =
                    (field(entry, "providerID"), field(entry, "modelID"))
                else {
                    continue;
                };
                let Some(&id) = routes.get(&(provider, route)) else {
                    continue;
                };
                if !shown.insert((provider, id)) {
                    continue;
                }
                let model = families[&(provider, id)].1;
                let raw_name = display_name(model, models).unwrap_or(id);
                let normalized =
                    if provider == "grok" && crate::chrome::grok_name_is_stale(raw_name, id) {
                        std::borrow::Cow::Owned(ycoding_schema::model::grok_display_name(id))
                    } else {
                        std::borrow::Cow::Borrowed(raw_name)
                    };
                let title = model_title(provider, id, &normalized);
                let display = provider_name(providers, provider);
                let mut row = if category == "Favorites" && provider != "grok" {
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
    for (provider, id, model_name, model) in catalog {
        if !shown.insert((provider, id)) {
            continue;
        }
        let name = provider_name(providers, provider);
        let title = model_title(provider, id, &model_name);
        let mut row = OptionRow::new(
            if searching || provider == "grok" {
                title.clone()
            } else {
                format!("{name}/{title}")
            },
            Pick::Model(model.clone()),
        );
        if searching || provider == "grok" {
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

/// The picker's rows: Auto leads the top-level list unless the filter rules it out.
pub(crate) fn list_options(
    models: &[Value],
    stage: &Stage,
    filter: &str,
    preference: Option<&crate::cycle::Preference>,
    providers: &[Value],
) -> Vec<OptionRow> {
    let mut rows = options(models, stage, filter, preference, providers);
    if matches!(stage, Stage::List) && "auto".starts_with(&filter.trim().to_lowercase()) {
        rows.insert(0, OptionRow::new("Auto", Pick::Selection(Value::Null)));
    }
    if matches!(stage, Stage::List)
        && CUSTOM
            .to_lowercase()
            .contains(&filter.trim().to_lowercase())
    {
        let mut custom = OptionRow::new(CUSTOM, Pick::Custom);
        custom.category = "Not listed".into();
        rows.push(custom);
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
        Stage::Provider { loading: true, .. } | Stage::Custom(_) => {}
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
        Stage::Speed(family) => {
            if let Some(family) = speed_family(family) {
                for (label, speed) in speed_rows(models, family) {
                    rows.push(OptionRow::new(label, Pick::Model(speed.clone())));
                }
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
                Pick::Model(model) => {
                    search_model_key(model, row.heading_title.as_deref().unwrap_or(&row.title))
                }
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

fn search_model_key(model: &Value, name: &str) -> (String, Vec<u64>, String, String, String) {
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

    fn picker_buffer(app: &App, size: (usize, usize)) -> crate::testing::Grid {
        crate::testing::grid(&crate::view::frame(app, size))
    }

    #[test]
    fn a_custom_model_is_applied_only_when_the_runtime_accepts_it() {
        let mut app = routed_picker();
        let size = (100, 40);
        let choose = |app: &mut App| {
            app.modal = crate::session::Modal::Models {
                selected: 0,
                filter: Default::default(),
                stage: Stage::List,
            };
            for character in "custom".chars() {
                app.press(Key::Char(character), size);
            }
            app.press(Key::Enter, size);
            for key in [
                Key::Paste("acme".into()),
                Key::Tab,
                Key::Paste("tiny-1".into()),
                Key::Enter,
            ] {
                app.press(key, size);
            }
        };
        choose(&mut app);
        let call = app.take_custom_switch().expect("switch");
        assert_eq!(call.operation, "session.switchModel");
        assert_eq!(
            call.request["payload"],
            json!({"model":{"providerID":"acme","id":"tiny-1"}})
        );
        assert!(app.take_custom_switch().is_none());
        app.settle_model_switch(Err(crate::session::Settlement::Rejected(
            "Unknown provider acme".into(),
        )));
        let shown = crate::view::frame(&app, size)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown.contains("Unknown provider acme"), "{shown}");
        assert!(!app.preferred_models.contains_key(&app.id));
        choose(&mut app);
        app.take_custom_switch().expect("switch");
        app.settle_model_switch(Ok(json!({"data":{}})));
        assert!(matches!(app.modal, crate::session::Modal::None));
    }

    #[test]
    fn the_custom_form_lists_the_models_configured_under_providers() {
        let mut app = routed_picker();
        app.providers = vec![
            json!({"id":"acme","name":"Acme","configured":["tiny-1","tiny-2"]}),
            json!({"id":"openai","name":"OpenAI"}),
        ];
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: Stage::Custom(Box::default()),
        };
        let shown = rendered_picker(&app, (100, 40)).join("\n");
        assert!(shown.contains("Configured in providers"), "{shown}");
        assert!(shown.contains("acme/tiny-1"), "{shown}");
        assert!(shown.contains("acme/tiny-2"), "{shown}");
        app.providers = vec![json!({"id":"openai","name":"OpenAI"})];
        let shown = rendered_picker(&app, (100, 40)).join("\n");
        assert!(!shown.contains("Configured in providers"), "{shown}");
    }

    #[test]
    fn a_configured_model_is_chosen_with_the_arrow_keys_and_enter() {
        let mut app = routed_picker();
        let size = (100, 40);
        app.providers = vec![json!({"id":"acme","name":"Acme","configured":["tiny-1","tiny-2"]})];
        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: Stage::Custom(Box::default()),
        };
        app.press(Key::Up, size);
        let shown = rendered_picker(&app, size).join("\n");
        assert!(shown.contains("› acme/tiny-2"), "{shown}");
        app.press(Key::Enter, size);
        let call = app.take_custom_switch().expect("switch");
        assert_eq!(
            call.request["payload"],
            json!({"model":{"providerID":"acme","id":"tiny-2"}})
        );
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
        assert_eq!(context_window(&mixed, None), "Context window not provided");
        assert_eq!(
            context_window(&mixed, Some("Work")),
            "Context window not provided"
        );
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
            *selected = 4;
        }
        let picker = dialog_state(&app, (120, 48)).unwrap();
        assert_eq!(picker.options[picker.select.selected].title, "Zulu new");
    }

    #[test]
    fn catalog_shows_one_model_across_recent_favorites_all_and_search() {
        let size = (120, 48);
        let mut app = routed_picker();
        let buffer = picker_buffer(&app, size);
        let rows = buffer.rows();
        assert!(rows[14].contains("WORKSPACE"));
        let content = (4..44)
            .map(|y| {
                buffer.row(y)[29..116]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        let recent = content
            .iter()
            .position(|row| row.trim() == crate::chrome::small_caps("Recent"))
            .expect("Recent heading in the model pane")
            + 4;
        let all = content
            .iter()
            .position(|row| row.trim() == "All Models")
            .expect("All Models heading in the model pane")
            + 4;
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
        assert!(
            rows.iter()
                .any(|row| row.trim_start_matches([' ', '▌']).trim() == "high")
        );
        assert!(
            !rows
                .iter()
                .any(|row| row.trim_start_matches([' ', '▌']).trim() == "low")
        );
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
            assert_eq!(hit(&app, size, row, right), Some(1));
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
    fn model_selection_keeps_the_workspace_and_inspector_outside_the_list() {
        for width in [118, 119, 135, 136, 144, 168] {
            let mut app = routed_picker();
            let size = (width, 48);
            app.press(Key::Down, size);
            let buffer = picker_buffer(&app, size);
            let rows = buffer.rows();
            let at = rows
                .iter()
                .position(|row| row.contains("Canonical") && row.contains("123K"))
                .expect("model and its context");
            assert!((4..44).contains(&at));
            let (prefix, _) = rows[at].split_once("Canonical").unwrap();
            let col = crate::terminal::cell_width(prefix);
            assert_eq!(hit(&app, size, at, col), Some(1));
            assert_eq!(hit(&app, size, 1, col), None);
            assert_eq!(hit(&app, size, at, 0), None);
            let details = rows.iter().find_map(|row| row.split_once("MODEL DETAILS"));
            assert_eq!(details.is_some(), width >= 136, "{size:?}");
            if let Some((prefix, _)) = details {
                let side = crate::terminal::cell_width(prefix);
                assert_eq!(hit(&app, size, at, side), None);
                app.press(Key::Click { col: side, row: at }, size);
                assert!(
                    rendered_picker(&app, size)
                        .iter()
                        .any(|row| row.contains("Select model"))
                );
                assert!(!app.preferred_models.contains_key(&app.id));
            }
            app.press(Key::Click { col, row: at }, size);
            assert!(
                rendered_picker(&app, size)
                    .iter()
                    .any(|row| row.contains("Select profile"))
            );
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
            selected: 81,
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
        assert_eq!(hit(&app, (120, 40), row, col), Some(81));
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
            assert_eq!(hit(&app, small, row, col), Some(81));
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
                    (text.trim().trim_start_matches(['▌', ' ', '✓']) == name).then(|| {
                        (
                            row,
                            crate::terminal::cell_width(&text[..text.find(name).unwrap()]),
                        )
                    })
                })
                .unwrap()
        };
        let (low_row, low_col) = locate("low");
        let (medium_row, medium_col) = locate("medium");
        let (high_row, high_col) = locate("high");
        let buffer = picker_buffer(&app, size);
        let (prefix, _) = rows[low_row]
            .split_once('✓')
            .expect("checked variant visible");
        let check_col = crate::terminal::cell_width(prefix);
        assert_eq!(
            buffer.cell((check_col as u16, low_row as u16)).unwrap().fg,
            iocraft::Color::Rgb {
                r: 115,
                g: 227,
                b: 189
            }
        );
        assert!(!rows[medium_row].contains('✓'));
        assert_eq!(
            buffer.row(medium_row)[medium_col].bg,
            iocraft::Color::Rgb {
                r: 42,
                g: 43,
                b: 56
            }
        );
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
    fn grok_historical_reference_uses_bundled_display_name_without_a_catalog() {
        let snapshot: Value = serde_json::from_slice(include_bytes!(
            "../../runtime/assets/models-dev.snapshot.json"
        ))
        .unwrap();
        let record = &snapshot["openrouter"]["models"]["x-ai/grok-4.7"];
        let id = record["id"]
            .as_str()
            .unwrap()
            .strip_prefix("x-ai/")
            .unwrap();
        let selection = json!({"providerID":"grok", "id":id, "variant":"medium"});
        assert_eq!(
            crate::chrome::model_label(&selection, &[], &[]).as_deref(),
            record["name"].as_str()
        );
        assert_eq!(selection["id"], "grok-4.7");
        assert_eq!(
            context_window(&selection, None),
            "500K catalog · limit unknown"
        );
        assert!(selection.get("limit").is_none());
    }

    #[test]
    fn grok_subscription_lists_the_model_and_all_reported_efforts() {
        let levels = ["low", "medium", "high", "xhigh"];
        let model = json!({
            "providerID":"grok", "id":"grok-4.7", "name":"Grok 4.7", "enabled":true,
            "variants":levels.map(|id| json!({"id":id})),
            "profiles":[{"name":"work", "variants":levels}]
        });
        let models = [model.clone()];
        let list = options(&models, &Stage::List, "", None, &[]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Grok 4.7");
        assert_eq!(list[0].description.as_deref(), Some("Grok"));
        for profile in [None, Some("work".to_owned())] {
            let stage = Stage::Variant(model.clone(), profile);
            let rows = options(&models, &stage, "", None, &[]);
            assert_eq!(
                rows.iter()
                    .map(|row| row.title.as_str())
                    .collect::<Vec<_>>(),
                levels
            );
        }
    }

    #[test]
    fn grok_catalog_rows_refresh_stale_names_and_preserve_aliases() {
        let stale_models = [
            json!({"providerID":"grok","id":"grok-4.7","name":"Grok/grok-4.7","enabled":true}),
            json!({"providerID":"grok","id":"grok-4.20","name":"grok/grok-4.20","enabled":true}),
            json!({"providerID":"grok","id":"grok-build-0.1","name":"grok-build-0.1","enabled":true}),
            json!({"providerID":"grok","id":"grok-4.6","name":"Team Grok","enabled":true}),
        ];
        let rows = options(&stale_models, &Stage::List, "", None, &[]);
        let title_for = |id: &str| {
            rows.iter()
                .find(|row| matches!(&row.pick, Pick::Model(m) if m["id"] == id))
                .map(|row| (row.title.as_str(), row.description.as_deref()))
        };
        assert_eq!(title_for("grok-4.7"), Some(("Grok 4.7", Some("Grok"))));
        assert_eq!(title_for("grok-4.20"), Some(("Grok 4.20", Some("Grok"))));
        assert_eq!(
            title_for("grok-build-0.1"),
            Some(("Grok Build 0.1", Some("Grok")))
        );
        assert_eq!(title_for("grok-4.6"), Some(("Team Grok", Some("Grok"))));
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
            !text.contains("Context window not provided")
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
                .any(|line| line
                    .text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|pair| pair == ["model", "p"]))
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
        let (stage, selected) = speed_stage(&models, &base, &model_ref(&models[1])).unwrap();
        assert_eq!(selected, 1);
        assert_eq!(title(&stage, &models, &[]), "Select speed");
        let rows = options(&models, &stage, "", None, &[]);
        assert_eq!(titles(&rows), ["Standard", "Fast"]);
        let Pick::Model(fast) = &rows[1].pick else {
            panic!("speed rows pick models")
        };
        assert_eq!(fast["id"], "sol-fast");
        let selected = choose_catalog_model(fast.clone(), &Value::Null, None).unwrap_err();
        assert!(matches!(selected, Stage::Variant(..)));
        assert!(speed_stage(&models, &models[3], &Value::Null).is_none());
        let orphans = [
            json!({"providerID":"openai","id":"orphan-b","name":"Orphan Ultrafast","enabled":true,"speed":{"base":"orphan","tier":"ultrafast"}}),
            json!({"providerID":"openai","id":"orphan-a","name":"Orphan Fast","enabled":true,"speed":{"base":"orphan","tier":"fast"}}),
        ];
        let list = options(&orphans, &Stage::List, "", None, &[]);
        assert_eq!(titles(&list), ["OpenAI/Orphan"]);
        let Pick::Model(model) = &list[0].pick else {
            panic!("model row should pick an offered route")
        };
        assert_eq!(model["id"], "orphan-a");
        let (stage, _) = speed_stage(&orphans, model, &Value::Null).unwrap();
        assert_eq!(
            titles(&options(&orphans, &stage, "", None, &[])),
            ["Fast", "Ultrafast"]
        );
    }

    #[test]
    fn speed_picker_panel_renders_base_rows_for_existing_recent_and_favorite_routes() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_speed".into()),
        );
        app.providers = vec![
            json!({"id":"openai","name":"OpenAI"}),
            json!({"id":"anthropic","name":"Anthropic"}),
        ];
        app.models = speed_catalog();
        app.models.extend([
            json!({"providerID":"anthropic","id":"opus","name":"Claude Opus","enabled":true}),
            json!({"providerID":"anthropic","id":"accelerated-opus","name":"Claude Opus Fast","enabled":true,"speed":{"base":"opus","tier":"fast"}}),
        ]);
        app.actions.models = Some(crate::cycle::Preference {
            recent: vec![
                json!({"providerID":"openai","modelID":"sol-fast"}),
                json!({"providerID":"openai","modelID":"sol"}),
            ],
            favorite: vec![json!({"providerID":"anthropic","modelID":"accelerated-opus"})],
            ..Default::default()
        });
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
        assert_eq!(list_text.matches("Sol").count(), 1, "{list_text}");
        assert!(
            list_text.contains(&crate::chrome::small_caps("Recent")),
            "{list_text}"
        );
        assert!(
            list_text.contains(&crate::chrome::small_caps("Favorites")),
            "{list_text}"
        );
        assert_eq!(list_text.matches("Claude Opus").count(), 1, "{list_text}");
        assert!(!list_text.contains("Sol Fast"), "{list_text}");
        assert!(!list_text.contains("Sol Ultrafast"), "{list_text}");
        assert!(!list_text.contains("Claude Opus Fast"), "{list_text}");

        let searched = options(&app.models, &Stage::List, "opus", None, &app.providers);
        assert_eq!(titles(&searched), ["Claude Opus"]);
        let scoped = Stage::Provider {
            integration: "anthropic".into(),
            serial: 0,
            loading: false,
        };
        assert_eq!(
            titles(&options(&app.models, &scoped, "opus", None, &app.providers)),
            ["Claude Opus"]
        );

        app.modal = crate::session::Modal::None;
        app.transcript.info = json!({"id":"ses_speed","model":{"providerID":"openai","id":"sol-fast","variant":"low"}});
        let frame = crate::view::session_frame(&app, size, "test", None, 0);
        let header = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .find(|text| text.contains("OpenAI/Sol"))
            .expect("the composer chip names the route");
        assert!(!header.contains("Sol Fast"), "{header}");

        app.modal = crate::session::Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: speed_stage(&app.models, &app.models[0], &Value::Null)
                .unwrap()
                .0,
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

    #[test]
    fn auto_leads_the_top_level_list_unless_the_filter_names_something_else() {
        for (filter, offered) in [("", true), ("au", true), ("gpt", false)] {
            let rows = super::list_options(&[], &super::Stage::List, filter, None, &[]);
            assert_eq!(
                rows.first().is_some_and(|row| row.title == "Auto"
                    && matches!(&row.pick, super::Pick::Selection(value) if value.is_null())),
                offered,
                "{filter}"
            );
        }
    }
}
