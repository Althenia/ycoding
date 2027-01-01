use gpui::{FontWeight, HighlightStyle, Stateful, StyledText, px};

use super::{
    shell::{self, alpha, glow, mono},
    *,
};
use crate::presentation::ShellPalette;

const WIDTH: f32 = 672.;
const ROW_HEIGHT: f32 = 34.;
const INSET: f32 = 18.;

fn title(label: &str, query: &str, palette: ShellPalette) -> StyledText {
    let mut start = 0;
    let highlights = palette::highlight(label, query)
        .into_iter()
        .filter_map(|(run, hit)| {
            let range = start..start + run.len();
            start = range.end;
            hit.then(|| {
                (
                    range,
                    HighlightStyle {
                        color: Some(alpha(palette.current_ink, 1.)),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                )
            })
        })
        .collect::<Vec<_>>();
    StyledText::new(label.to_owned()).with_highlights(highlights)
}

impl Desktop {
    fn palette_row(
        &self,
        action: &palette::Action,
        active: bool,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        let body = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.5))
                    .text_color(rgb(palette.ink))
                    .when(active, |text| text.font_weight(FontWeight::MEDIUM))
                    .child(title(&action.label, &self.palette.query, palette)),
            )
            .when_some(action.shortcut.clone(), |row, shortcut| {
                row.child(
                    mono()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(shortcut.replace("+", "").replace(", ", " ")),
                )
            });
        let sender = self.sender.clone();
        let run = action.run.clone();
        let label = match (&action.detail, &action.shortcut) {
            (Some(detail), Some(shortcut)) => {
                format!("{}, {detail}, shortcut {shortcut}", action.label)
            }
            (Some(detail), None) => format!("{}, {detail}", action.label),
            (None, Some(shortcut)) => format!("{}, shortcut {shortcut}", action.label),
            (None, None) => action.label.clone(),
        };
        gpui_view::action_button_with_body(
            format!("command-{}", action.id),
            body,
            label,
            None,
            Rc::new(move || {
                let _ = sender.try_send(Action::PaletteChoose(run.clone()));
            }),
        )
        .w_full()
        .flex_none()
        .h(px(ROW_HEIGHT))
        .pl(px(if active { INSET - 3. } else { INSET }))
        .pr(px(INSET))
        .py_0()
        .flex()
        .items_center()
        .rounded_none()
        .font_weight(FontWeight::NORMAL)
        .when(active, |row| {
            row.bg(rgb(palette.selected))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
        .when(!active, |row| {
            row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
        })
        .focus_visible(move |style| style.shadow(glow(palette)))
    }

    pub(super) fn models_overlay(
        &mut self,
        palette: ShellPalette,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 48.).min(896.);
        let height = (f32::from(viewport.height) - 120.).clamp(320., 560.);
        let body = self.models_panel(palette, window, cx);
        if self.screen_index.model_page {
            let narrow = f32::from(viewport.width) < 760.;
            return self.models_page(body, narrow, palette);
        }
        let sheet = shell::overlay(div(), palette)
            .id("model-panel")
            .scene_probe("model-panel")
            .role(Role::Dialog)
            .aria_label("Models")
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .max_h(px(height))
            .overflow_hidden()
            .child(body);
        self.sheet_over_scrim(sheet, "models", Action::CloseModels, animate, palette)
    }

    fn models_page(&self, body: Div, narrow: bool, palette: ShellPalette) -> AnyElement {
        let header = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(panels::caps("Session tools", palette))
                    .child(
                        div()
                            .id("model-page-title")
                            .role(Role::Heading)
                            .aria_label("Profile & effort")
                            .text_size(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child("Profile & effort"),
                    ),
            )
            .child(self.button("model-page-close", "Close", None, Action::CloseModels));
        let page = div()
            .id("model-panel")
            .scene_probe("model-panel")
            .role(Role::Dialog)
            .aria_label("Models")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(if narrow { 16. } else { 48. }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(920.))
                    .mx_auto()
                    .gap(px(24.))
                    .child(header)
                    .when(self.model.is_none(), |page| {
                        page.child(self.model_rows(palette))
                    })
                    .child(body),
            );
        div()
            .absolute()
            .inset_0()
            .top(px(65.))
            .flex()
            .occlude()
            .bg(rgb(palette.canvas))
            .when(!narrow, |layer| {
                layer.child(self.access_nav(77, false, palette))
            })
            .child(page)
            .into_any_element()
    }

    fn model_rows(&self, palette: ShellPalette) -> Div {
        let source = self.model_source();
        let menus = view::visible(&self.state.models, self.state.connection.revision())
            .filter(|catalog| catalog.source == source)
            .map_or_else(unlisted_model_menus, |catalog| {
                page_model_menus(catalog, self.model_prior(catalog))
            });
        let mut rows = div().flex().flex_col();
        for (name, current, choices) in menus {
            let value = if choices.len() > 1 {
                let id = format!("model-row-{}", name.to_lowercase());
                let entries = choices
                    .into_iter()
                    .map(|(label, active, choice)| {
                        let sender = self.sender.clone();
                        let activate: Rc<dyn Fn()> = Rc::new(move || {
                            let _ = sender.try_send(Action::Model(choice.clone()));
                        });
                        (format!("{id}-{label}"), label, active, activate)
                    })
                    .collect();
                settings_pages::PrefMenu::new(id, name, current, entries, palette)
                    .into_any_element()
            } else {
                div()
                    .text_color(rgb(palette.secondary_ink))
                    .child(current)
                    .into_any_element()
            };
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(div().text_size(px(16.)).child(name))
                    .child(value),
            );
        }
        rows
    }

    pub(super) fn sheet_over_scrim(
        &self,
        sheet: Stateful<Div>,
        id: &'static str,
        close: Action,
        animate: bool,
        palette: ShellPalette,
    ) -> AnyElement {
        let sheet = if animate {
            motion::rise(
                sheet,
                gpui::ElementId::Name(format!("{id}-sheet-in").into()),
            )
        } else {
            sheet.into_any_element()
        };
        let sender = self.sender.clone();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(format!("{id}-scrim"))
                    .absolute()
                    .inset_0()
                    .bg(alpha(palette.terminal, 0.55))
                    .on_click(move |_, _, cx| {
                        let _ = sender.try_send(close.clone());
                        cx.stop_propagation();
                    }),
            )
            .child(sheet)
            .into_any_element()
    }

    pub(super) fn palette_overlay(
        &mut self,
        palette: ShellPalette,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 48.).min(WIDTH);
        let height = (f32::from(viewport.height) - 120.).clamp(320., 560.);
        let actions = self.palette_actions();
        let query = self.palette.query.clone();
        let sections = palette::sections(&actions, &query);
        let total: usize = sections.iter().map(|(_, rows)| rows.len()).sum();
        let active = self.palette.active.min(total.saturating_sub(1));
        let field = if self.mirror_inputs() {
            let typed = query.is_empty();
            div()
                .flex()
                .items_center()
                .text_size(px(15.))
                .when(!typed, |line| {
                    line.child(div().text_color(rgb(palette.ink)).child(query.clone()))
                })
                .child(div().w(px(1.5)).h(px(18.)).bg(rgb(palette.focus)))
                .when(typed, |line| {
                    line.child(
                        div()
                            .ml_1()
                            .text_color(rgb(palette.tertiary_ink))
                            .child("Search commands"),
                    )
                })
                .into_any_element()
        } else {
            self.field("palette", "Search commands", "", None, window, cx)
        };
        let search = div()
            .id("palette-search")
            .scene_probe("palette-search")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .px(px(INSET))
            .py(px(14.))
            .bg(rgb(palette.chrome))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                mono()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.current_ink))
                    .child("›"),
            )
            .child(div().flex_1().min_w_0().child(field))
            .child(
                mono()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("esc"),
            );
        let mut list = div()
            .id("palette-list")
            .scene_probe("palette-list")
            .role(Role::List)
            .aria_label("Commands")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .pt_2()
            .pb(px(10.))
            .overflow_y_scroll()
            .track_scroll(&self.palette_scroll);
        let mut index = 0;
        for (position, (group, rows)) in sections.iter().enumerate() {
            if position > 0 {
                list = list.child(
                    div()
                        .flex_none()
                        .h(px(1.))
                        .my(px(6.))
                        .bg(rgb(palette.divider)),
                );
            }
            list = list.child(
                div()
                    .id(format!("palette-group-{}", group.label()))
                    .scene_probe(&format!("palette-group-{}", group.label()))
                    .flex_none()
                    .px(px(INSET))
                    .pt(px(if position == 0 { 6. } else { 4. }))
                    .pb_1()
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.tertiary_ink))
                    .child(group.label().to_uppercase()),
            );
            for action in rows {
                let row = self.palette_row(action, index == active, palette);
                list = list.child(if query.trim().is_empty() {
                    motion::enter_nth(row, format!("palette-row-in-{index}"), index)
                } else {
                    row.into_any_element()
                });
                index += 1;
            }
        }
        if total == 0 {
            list = list.child(
                div()
                    .id("palette-empty")
                    .scene_probe("palette-empty")
                    .role(Role::Status)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(INSET))
                    .py_6()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(rgb(palette.ink))
                            .child("Nothing by that name"),
                    )
                    .child(
                        div()
                            .text_size(px(crate::presentation::tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("Try another word for “{}”", query.trim())),
                    ),
            );
        }
        let sheet = shell::overlay(div(), palette)
            .id("command-palette")
            .scene_probe("palette-sheet")
            .role(Role::Dialog)
            .aria_label("Commands")
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .child(search)
            .child(list);
        self.sheet_over_scrim(sheet, "palette", Action::Palette, animate, palette)
    }
}

type ModelMenu = (&'static str, String, Vec<(String, bool, ui::ModelChoice)>);

fn page_model_menus(
    catalog: &ui::ModelCatalog,
    prior: Option<(&ui::ModelIdentity, Option<&str>, Option<&str>)>,
) -> [ModelMenu; 3] {
    prior
        .or_else(|| {
            catalog.next_choice().map(|choice| {
                (
                    &choice.identity,
                    choice.profile.as_deref(),
                    choice.variant.as_deref(),
                )
            })
        })
        .and_then(|(identity, profile, variant)| {
            let item = catalog
                .items
                .iter()
                .find(|item| &item.identity == identity)?;
            Some(model_menus(&catalog.items, item, profile, variant))
        })
        .unwrap_or_else(unlisted_model_menus)
}

fn unlisted_model_menus() -> [ModelMenu; 3] {
    ["Profile", "Reasoning", "Speed"]
        .map(|name| (name, "Model not in catalog".to_owned(), Vec::new()))
}

fn model_menus(
    items: &[ui::ModelItem],
    item: &ui::ModelItem,
    profile: Option<&str>,
    variant: Option<&str>,
) -> [ModelMenu; 3] {
    let choice = |profile: Option<&str>, variant: Option<&str>| ui::ModelChoice {
        identity: item.identity.clone(),
        profile: profile.map(str::to_owned),
        variant: variant.map(str::to_owned),
    };
    let profiles = item
        .enabled
        .then(|| {
            (
                "Provider default".to_owned(),
                profile.is_none(),
                choice(None, None),
            )
        })
        .into_iter()
        .chain(item.profiles.iter().map(|option| {
            (
                view::safe_text(&option.name),
                profile == Some(option.name.as_str()),
                choice(Some(&option.name), None),
            )
        }))
        .collect::<Vec<_>>();
    let variants = view::variants(item, profile).unwrap_or_default();
    let reasoning = if variants.is_empty() {
        Vec::new()
    } else {
        (!item.variant_only())
            .then(|| {
                (
                    "Default".to_owned(),
                    variant.is_none(),
                    choice(profile, None),
                )
            })
            .into_iter()
            .chain(variants.iter().map(|value| {
                (
                    view::safe_text(value),
                    variant == Some(value.as_str()),
                    choice(profile, Some(value)),
                )
            }))
            .collect()
    };
    let speeds = crate::model_picker::speeds(items, item, profile, variant)
        .map(|(label, active, choice)| (label.to_owned(), active, choice))
        .collect::<Vec<_>>();
    [
        ("Profile", profiles),
        ("Reasoning", reasoning),
        ("Speed", speeds),
    ]
    .map(|(name, choices)| {
        let current = match choices.iter().find(|(_, active, _)| *active) {
            Some((label, _, _)) => label.clone(),
            None if choices.is_empty() => "Not offered by this model".to_owned(),
            None => "No option selected".to_owned(),
        };
        (name, current, choices)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_on_the_backend_default_shows_that_models_values() {
        let identity = |id: &str| ui::ModelIdentity {
            provider_id: "openai".into(),
            id: id.into(),
        };
        let choice = |id: &str, variant: Option<&str>| ui::ModelChoice {
            identity: identity(id),
            profile: None,
            variant: variant.map(str::to_owned),
        };
        let mut catalog = ui::ModelCatalog {
            configured: Vec::new(),
            source: ui::ModelSource::Session("ses_a".into()),
            items: vec![ui::ModelItem {
                identity: identity("sol"),
                name: "Sol".into(),
                enabled: true,
                context_limit: 128_000,
                variants: vec!["high".into()],
                profiles: Vec::new(),
                speed: None,
            }],
            current: None,
            default: Some(choice("sol", Some("high"))),
            running: false,
            agents: Vec::new(),
            location_default: None,
        };
        fn values(
            catalog: &ui::ModelCatalog,
            prior: Option<(&ui::ModelIdentity, Option<&str>, Option<&str>)>,
        ) -> [String; 3] {
            page_model_menus(catalog, prior).map(|row| row.1)
        }
        assert_eq!(
            values(&catalog, None),
            ["Provider default", "high", "Not offered by this model"]
        );
        let removed = identity("removed");
        assert_eq!(
            values(&catalog, Some((&removed, None, None))),
            ["Model not in catalog"; 3]
        );
        catalog.default = Some(choice("removed", None));
        assert_eq!(values(&catalog, None), ["Model not in catalog"; 3]);
    }

    #[test]
    fn antigravity_reasoning_menu_only_offers_reported_efforts() {
        let item = ui::ModelItem {
            identity: ui::ModelIdentity {
                provider_id: "antigravity".into(),
                id: "gemini-4-neon".into(),
            },
            name: "Gemini 4 Neon".into(),
            enabled: false,
            context_limit: 128_000,
            variants: vec!["low".into(), "high".into()],
            profiles: Vec::new(),
            speed: None,
        };
        let [profile, reasoning, _] =
            model_menus(std::slice::from_ref(&item), &item, None, Some("high"));
        assert!(profile.2.is_empty());
        assert_eq!(reasoning.1, "high");
        assert_eq!(reasoning.2.len(), 2);
        assert_eq!(reasoning.2[0].2.variant.as_deref(), Some("low"));
        assert_eq!(reasoning.2[1].2.variant.as_deref(), Some("high"));
    }

    #[test]
    fn profile_reasoning_and_speed_rows_offer_only_what_the_catalog_reports() {
        let item = ui::ModelItem {
            identity: ui::ModelIdentity {
                provider_id: "openai".into(),
                id: "sol".into(),
            },
            name: "Sol".into(),
            enabled: true,
            context_limit: 128_000,
            variants: vec!["high".into()],
            profiles: Vec::new(),
            speed: None,
        };
        let [profile, reasoning, speed] =
            model_menus(std::slice::from_ref(&item), &item, None, Some("high"));
        assert_eq!(
            (profile.0, profile.1.as_str()),
            ("Profile", "Provider default")
        );
        assert_eq!((reasoning.1.as_str(), reasoning.2.len()), ("high", 2));
        assert_eq!(
            (speed.1.as_str(), speed.2.len()),
            ("Not offered by this model", 0)
        );
    }
}
