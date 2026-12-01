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

fn dialog_state(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<(
    crate::dialog::Select,
    Vec<crate::dialog::SelectOption>,
    crate::dialog::View,
    usize,
)> {
    let crate::session::Modal::Models {
        selected,
        filter,
        stage,
    } = &app.modal
    else {
        return None;
    };
    let options = options(
        &app.models,
        stage,
        &filter.text(),
        app.actions.models.as_ref(),
        &app.providers,
    )
    .into_iter()
    .map(|(title, _)| crate::dialog::SelectOption {
        title,
        description: None,
        category: String::new(),
        keywords: String::new(),
        footer: String::new(),
        status: false,
        current: false,
    })
    .collect::<Vec<_>>();
    let view = crate::dialog::View::new(&options, "", &[]);
    let viewport = if size.1 < 12 {
        size.1.saturating_sub(2).min(options.len().max(1))
    } else {
        crate::dialog::viewport(
            crate::dialog::Layout::Dialog,
            (
                size.0.saturating_sub(4).min(crate::dialog::PANEL_WIDTH),
                size.1,
            ),
            &view,
        )
    };
    let mut select = crate::dialog::Select {
        filter: filter.clone(),
        selected: (*selected).min(options.len().saturating_sub(1)),
        offset: 0,
    };
    select.move_to(select.selected, &view, viewport, true);
    Some((select, options, view, viewport))
}

pub(crate) fn panel(
    app: &crate::session::App,
    size: (usize, usize),
) -> Option<crate::dialog::Panel> {
    let (select, options, view, viewport) = dialog_state(app, size)?;
    let crate::session::Modal::Models { stage, .. } = &app.modal else {
        return None;
    };
    let title = match stage {
        Stage::List => "Select model",
        Stage::Profile(_) => "Select profile",
        Stage::Variant(..) => "Select variant",
    };
    let width = size.0.saturating_sub(4).min(crate::dialog::PANEL_WIDTH);
    let height = if size.1 < 12 {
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
    if size.1 < 12 {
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
    panel.x = size.0.saturating_sub(panel.width) / 2;
    if let Some((column, _)) = &mut panel.cursor {
        *column += panel.x;
    }
    panel.cursor = panel.cursor.filter(|(column, row)| {
        *column < panel.x + panel.width && *column < size.0 && *row < size.1
    });
    Some(panel)
}

pub(crate) fn hit(
    app: &crate::session::App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    let (select, _, view, viewport) = dialog_state(app, size)?;
    let panel = panel(app, size)?;
    if !(panel.x..panel.x + panel.width).contains(&col) {
        return None;
    }
    let row = row.checked_sub(panel.y)?;
    let row = if size.1 < 12 {
        row.checked_sub(2)? + crate::dialog::LIST_TOP
    } else {
        row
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
    use crate::{session::{App, Modal}, terminal::{Editor, Key}};

    fn routed_picker() -> App {
        let mut app = App::new(
            ycoding_client::Location { directory: "/synthetic".into(), workspace_id: None },
            crate::launch::Selection::Exact("ses_model".into()),
        );
        app.models = vec![
            json!({"providerID":"acme","id":"canonical","name":"Canonical","enabled":true,"limit":{"context":123456,"output":8192},"profiles":[{"name":"team-east","active":true},{"name":"team-west","active":false}]}),
            json!({"providerID":"other","id":"fallback","name":"Fallback","enabled":true,"limit":{"output":4096}}),
        ];
        app.providers = vec![json!({"id":"acme","name":"Acme"}), json!({"id":"other","name":"Other"})];
        app.actions.models = Some(crate::cycle::decode(&json!({"recent":[
            {"providerID":"acme","modelID":"canonical","profile":"team-west"},
            {"providerID":"acme","modelID":"canonical","profile":"team-east"},
        ]}), None));
        app.modal = Modal::Models { selected: 0, filter: Editor::default(), stage: Stage::List };
        app
    }

    fn rendered_picker(app: &App, size: (usize, usize)) -> Vec<String> {
        let frame = crate::view::frame(app, size);
        let (width, height) = (size.0 as u16, size.1 as u16);
        let mut display = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        display.draw(|target| crate::terminal::render_screen(target, &frame, false)).unwrap();
        let buffer = display.backend().buffer();
        (0..height).map(|row| (0..width).map(|col| buffer.cell((col, row)).unwrap().symbol()).collect()).collect()
    }

    #[test]
    fn recent_model_rows_preserve_account_identity_and_also_appear_in_all_models() {
        let size = (120, 48);
        let mut app = routed_picker();
        let rows = rendered_picker(&app, size);
        let recent = rows.iter().position(|row| row.trim() == "Recent").unwrap();
        let all = rows.iter().position(|row| row.trim() == "All Models").unwrap();
        let west = rows.iter().position(|row| row.contains("Canonical") && row.contains("team-west")).unwrap();
        let east = rows.iter().position(|row| row.contains("Canonical") && row.contains("team-east")).unwrap();
        assert!(recent < west && west < east && east < all, "{rows:?}");
        assert!(rows[west].contains("Acme") && rows[east].contains("Acme"));
        assert!(rows[all + 1..].iter().any(|row| row.contains("Canonical")));
        app.press(Key::Paste("team-east".into()), size);
        app.press(Key::Enter, size);
        let selected = app.preferred_models.get(&app.id).unwrap();
        assert_eq!(selected, &json!({"providerID":"acme","id":"canonical","profile":"team-east"}));

        let mut app = routed_picker();
        app.press(Key::Down, size);
        app.press(Key::Enter, size);
        assert_eq!(app.preferred_models[&app.id]["profile"], "team-east");
    }

    #[test]
    fn model_details_show_account_capacity_at_wide_and_narrow_widths() {
        let mut app = routed_picker();
        let wide = rendered_picker(&app, (120, 42));
        let detail = wide.iter().find(|row| row.contains("Context window:")).unwrap();
        assert!(detail.find("Context window:").unwrap() > 55 && detail.contains("Unavailable"), "{detail}");
        let narrow = (36, 12);
        let text = rendered_picker(&app, narrow).join("\n");
        assert!(text.contains("Context window:") && text.contains("Unavailable") && text.contains("Account profile: team-west"), "{text}");
        app.press(Key::Down, narrow);
        let text = rendered_picker(&app, narrow).join("\n");
        assert!(text.contains("123,456") && text.contains("Account profile: team-east"), "{text}");
        app.press(Key::Ctrl('f'), narrow);
        assert_eq!(app.actions.models.as_ref().unwrap().favorite[0]["modelID"], "canonical");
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
