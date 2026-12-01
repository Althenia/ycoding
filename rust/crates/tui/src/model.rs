use crate::wire::field;
use serde_json::{Value, json};

pub(crate) enum Stage {
    List,
    Provider {
        integration: String,
        serial: u64,
        loading: bool,
    },
    Profile(Value),
    Variant(Value, Option<String>),
}

pub(crate) enum Pick {
    Model(Value),
    Profile(Value, Option<String>),
    Selection(Value),
}

struct Picker {
    select: crate::dialog::Select,
    options: Vec<crate::dialog::SelectOption>,
    view: crate::dialog::View,
    viewport: usize,
    details: Option<[String; 2]>,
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
    let details = choices
        .get(selected)
        .and_then(|choice| choice.pick.route(stage))
        .map(|(model, profile)| {
            let context = context_window(model, profile);
            let profile = profile.unwrap_or("provider default");
            [
                format!("Context window: {context}"),
                format!("Account profile: {profile}"),
            ]
        });
    let first_catalog = choices.iter().position(|choice| choice.catalog);
    let options = choices
        .into_iter()
        .map(|choice| crate::dialog::SelectOption {
            title: choice.title,
            description: choice.description,
            category: if compact || !query.trim().is_empty() {
                String::new()
            } else {
                choice.category
            },
            keywords: String::new(),
            footer: String::new(),
            status: false,
            current: false,
        })
        .collect::<Vec<_>>();
    let mut view = crate::dialog::View::new(&options, "", &[]);
    if !compact
        && query.trim().is_empty()
        && let Some(first) = first_catalog
    {
        view.section_before(first, "All Models");
    }
    let viewport = if compact {
        size.1.saturating_sub(4).min(options.len().max(1))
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
        viewport,
        details,
    })
}

pub(crate) fn panel(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<crate::dialog::Panel> {
    let Picker {
        select,
        options,
        view,
        viewport,
        details,
    } = dialog_state(app, size)?;
    let crate::session::Modal::Models { stage, .. } = &app.modal else {
        return None;
    };
    let title = title(stage, &app.models, &app.providers);
    let width = size.0.saturating_sub(4).min(crate::dialog::PANEL_WIDTH);
    let height = if size.1 < 16 {
        (viewport + 6) * 2
    } else {
        size.1
    };
    let mut panel = crate::dialog::select_panel(
        title,
        &select,
        &options,
        &view,
        (width, height),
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
            .take(size.1)
            .collect();
        panel.y = 0;
        panel.cursor = panel
            .cursor
            .map(|(column, _)| (column, 1))
            .filter(|_| size.1 >= 2);
    }
    if let Some(details) = details.as_ref()
        && size.0 >= 120
        && size.1 >= 16
    {
        let left_width = width / 2;
        let list = crate::dialog::select_panel(
            title,
            &select,
            &options,
            &view,
            (left_width, height),
            crate::dialog::Layout::Dialog,
        );
        for (index, (line, left)) in panel
            .lines
            .iter_mut()
            .zip(list.lines)
            .enumerate()
            .skip(crate::dialog::LIST_TOP - 1)
        {
            let cells = details
                .get(index - (crate::dialog::LIST_TOP - 1))
                .map(|detail| (3, detail))
                .into_iter();
            let right = detail_row(width - left_width, cells);
            line.text = left.text + &right.text;
            line.spans = left.spans.into_iter().chain(right.spans).collect();
        }
    } else if let Some(details) = details {
        for detail in details
            .into_iter()
            .take(size.1.saturating_sub(panel.y + panel.lines.len()))
        {
            panel.lines.push(detail_row(width, [(3, &detail)]));
        }
    }
    panel.x = size.0.saturating_sub(panel.width) / 2;
    if let Some((column, _)) = &mut panel.cursor {
        *column += panel.x;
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
        Stage::Variant(..) => "Select variant",
    }
}

fn detail_row<'a>(
    width: usize,
    cells: impl IntoIterator<Item = (usize, &'a String)>,
) -> crate::terminal::Line {
    use crate::dialog::{PANEL, SUBDUED, row, style};
    row(
        width,
        cells
            .into_iter()
            .map(|(column, detail)| {
                (
                    column,
                    crate::terminal::safe(detail),
                    style(SUBDUED, PANEL, false),
                )
            })
            .collect(),
    )
}

pub(crate) fn hit(
    app: &crate::session::App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    let Picker {
        select,
        view,
        viewport,
        details,
        ..
    } = dialog_state(app, size)?;
    let width = size.0.saturating_sub(4).min(crate::dialog::PANEL_WIDTH);
    let x = size.0.saturating_sub(width) / 2;
    let list_width = if size.0 >= 120 && size.1 >= 16 && details.is_some() {
        width / 2
    } else {
        width
    };
    if !(x..x + list_width).contains(&col) {
        return None;
    }
    let row = if size.1 < 16 {
        row.checked_sub(2)? + crate::dialog::LIST_TOP
    } else {
        row.checked_sub(crate::dialog::dialog_geometry((width, size.1), viewport).1)?
    };
    select.hit(&view, row, viewport)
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
        for choice in &choices {
            if let Pick::Selection(value) = &choice.pick
                && value["variant"].as_str() == Some(variant)
            {
                return Ok(value.clone());
            }
        }
    }
    if choices.len() == 1
        && let Some(Pick::Selection(value)) = choices.into_iter().next().map(|choice| choice.pick)
    {
        return Ok(value);
    }
    Err(next)
}

pub(crate) struct OptionRow {
    pub title: String,
    pub pick: Pick,
    category: String,
    description: Option<String>,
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
    let available = match profile {
        Some(name) => profiles(model)
            .any(|entry| field(entry, "name") == Some(name) && entry["active"] == true),
        None => model["enabled"] == true,
    };
    let Some(limit) = model["limit"]["context"]
        .as_u64()
        .filter(|limit| available && *limit > 0)
    else {
        return "Unavailable".into();
    };
    let digits = limit.to_string();
    let mut formatted = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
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

pub(crate) async fn refresh_provider_catalog(
    client: &ycoding_client::Client,
    location: &ycoding_client::Location,
) -> std::io::Result<ProviderCatalog> {
    let read = |operation| async move {
        let mut result = crate::wire::read(
            client,
            operation,
            ycoding_client::Scope::Location(location.clone()),
            json!({"query":{}}),
        )
        .await?;
        result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| std::io::Error::other("Invalid provider model catalog"))
    };
    let (models, providers) = tokio::try_join!(read("model.list"), read("provider.list"))?;
    Ok(ProviderCatalog { models, providers })
}

fn provider_name<'a>(providers: &'a [Value], provider: &'a str) -> &'a str {
    providers
        .iter()
        .find(|entry| field(entry, "id") == Some(provider))
        .and_then(|entry| field(entry, "name"))
        .unwrap_or(provider)
}

fn catalog_rows(
    models: &[Value],
    preference: Option<&crate::cycle::Preference>,
    providers: &[Value],
    searching: bool,
) -> Vec<OptionRow> {
    let mut catalog = models
        .iter()
        .filter(|model| model["status"] != "deprecated")
        .filter(|model| model["enabled"] == true || profiles(model).next().is_some())
        .filter_map(|model| Some((field(model, "providerID")?, field(model, "id")?, model)))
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
    catalog.sort_by_key(|&(provider, id, model)| {
        (
            provider_name(providers, provider),
            provider,
            field(model, "name").unwrap_or(id),
            id,
        )
    });
    let mut rows = Vec::new();
    if !searching && let Some(preference) = preference {
        for (category, entries) in [
            ("Favorites", &preference.favorite),
            ("Recent", &preference.recent),
        ] {
            let mut seen = std::collections::HashSet::new();
            for entry in entries {
                let Some(&(provider, id, model)) = catalog.iter().find(|&&(provider, id, _)| {
                    entry["providerID"] == provider && entry["modelID"] == id
                }) else {
                    continue;
                };
                let profile = field(entry, "profile");
                if !seen.insert((provider, id, profile))
                    || profile.is_some_and(|name| {
                        !profiles(model).any(|item| field(item, "name") == Some(name))
                    })
                    || (category == "Recent" && profile.is_none() && model["enabled"] != true)
                {
                    continue;
                }
                let pick = if category == "Favorites" && profile.is_none() {
                    Pick::Model(model.clone())
                } else {
                    Pick::Profile(model.clone(), profile.map(str::to_owned))
                };
                let title = model_title(provider, id, model);
                let provider_name = provider_name(providers, provider);
                let profile_label = profile.unwrap_or("provider default");
                let (title, description) = if category == "Favorites" {
                    (format!("{provider_name}/{title}"), profile_label.to_owned())
                } else {
                    (title, format!("{provider_name} · {profile_label}"))
                };
                let mut row = OptionRow::new(title, pick);
                row.category = category.into();
                row.description = Some(description);
                rows.push(row);
            }
        }
    }
    for (provider, id, model) in catalog {
        let name = provider_name(providers, provider);
        let title = model_title(provider, id, model);
        let mut row = OptionRow::new(format!("{name}/{title}"), Pick::Model(model.clone()));
        row.category = if matches!(name, "Recent" | "Favorites")
            || providers.iter().any(|entry| {
                field(entry, "id") != Some(provider) && field(entry, "name") == Some(name)
            }) {
            format!("{name} ({provider})")
        } else {
            name.into()
        };
        row.keywords = format!("{provider} {id}");
        row.catalog = true;
        rows.push(row);
        if searching {
            for profile in profiles(model).filter_map(|entry| field(entry, "name")) {
                let mut row = OptionRow::new(
                    format!("{name}/{title}"),
                    Pick::Profile(model.clone(), Some(profile.into())),
                );
                row.description = Some(profile.into());
                row.keywords = format!("{provider} {id}");
                rows.push(row);
            }
        }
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
        Stage::Profile(model) => {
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
        Stage::Variant(model, profile) => {
            let mut choice = json!({"providerID":model["providerID"],"id":model["id"]});
            if let Some(profile) = profile {
                choice["profile"] = json!(profile);
            }
            rows.push(OptionRow::new("Default", Pick::Selection(choice.clone())));
            let variants = match profile {
                Some(name) => profiles(model)
                    .find(|profile| profile["name"] == *name)
                    .and_then(|profile| profile["variants"].as_array()),
                None => model["variants"].as_array(),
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
    order
        .into_iter()
        .filter_map(|index| rows[index].take())
        .collect()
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
            json!({"providerID":"acme","id":"canonical","name":"Canonical","enabled":true,"limit":{"context":123456,"output":8192},"profiles":[{"name":"team-east","active":true},{"name":"team-west","active":false}]}),
            json!({"providerID":"other","id":"fallback","name":"Fallback","enabled":true,"limit":{"output":4096}}),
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

    fn rendered_picker(app: &App, size: (usize, usize)) -> Vec<String> {
        let frame = crate::view::frame(app, size);
        let (width, height) = (size.0 as u16, size.1 as u16);
        let mut display =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        display
            .draw(|target| crate::terminal::render_screen(target, &frame, false))
            .unwrap();
        let buffer = display.backend().buffer();
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|col| buffer.cell((col, row)).unwrap().symbol())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn recent_model_rows_preserve_account_identity_and_also_appear_in_all_models() {
        let size = (120, 48);
        let mut app = routed_picker();
        let rows = rendered_picker(&app, size);
        let recent = rows.iter().position(|row| row.trim() == "Recent").unwrap();
        let all = rows
            .iter()
            .position(|row| row.trim() == "All Models")
            .unwrap();
        let west = rows
            .iter()
            .position(|row| row.contains("Canonical") && row.contains("team-west"))
            .unwrap();
        let east = rows
            .iter()
            .position(|row| row.contains("Canonical") && row.contains("team-east"))
            .unwrap();
        assert!(recent < west && west < east && east < all, "{rows:?}");
        assert!(rows[west].contains("Acme") && rows[east].contains("Acme"));
        assert!(rows[all + 1..].iter().any(|row| row.contains("Canonical")));
        app.press(Key::Paste("team-east".into()), size);
        app.press(Key::Enter, size);
        let selected = app.preferred_models.get(&app.id).unwrap();
        assert_eq!(
            selected,
            &json!({"providerID":"acme","id":"canonical","profile":"team-east"})
        );

        let mut app = routed_picker();
        app.press(Key::Down, size);
        app.press(Key::Enter, size);
        assert_eq!(app.preferred_models[&app.id]["profile"], "team-east");
    }

    #[test]
    fn model_details_show_account_capacity_at_wide_and_narrow_widths() {
        let mut app = routed_picker();
        let wide = rendered_picker(&app, (120, 42));
        let detail = wide
            .iter()
            .find(|row| row.contains("Context window:"))
            .unwrap();
        assert!(
            detail.find("Context window:").unwrap() > 55 && detail.contains("Unavailable"),
            "{detail}"
        );
        let narrow = (36, 12);
        let text = rendered_picker(&app, narrow).join("\n");
        assert!(
            text.contains("Context window:")
                && text.contains("Unavailable")
                && text.contains("Account profile: team-west"),
            "{text}"
        );
        app.press(Key::Down, narrow);
        let text = rendered_picker(&app, narrow).join("\n");
        assert!(
            text.contains("123,456") && text.contains("Account profile: team-east"),
            "{text}"
        );
        app.press(Key::Ctrl('f'), narrow);
        assert_eq!(
            app.actions.models.as_ref().unwrap().favorite[0]["modelID"],
            "canonical"
        );
        assert_eq!(
            app.actions.models.as_ref().unwrap().favorite[0]["profile"],
            "team-east"
        );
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
        let small = crate::view::frame(&app, (40, 8));
        let (row, col) = small
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.text.find("model-080").map(|col| (row, col)))
            .unwrap();
        assert_eq!(hit(&app, (40, 8), row, col), Some(80));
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
                .any(|line| line.text.contains("p/model"))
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
        let stage = Stage::Variant(model, Some("team".into()));
        let rows = options(&[], &stage, "", None, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Default");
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
}
