use std::time::Duration;

use gpui::{Animation, FontWeight, HighlightStyle, Stateful, StyledText, ease_out_quint, px};

use super::{
    shell::{alpha, glow, lifted, mono},
    *,
};
use crate::presentation::ShellPalette;

const WIDTH: f32 = 620.;
const ROW_HEIGHT: f32 = 34.;
const INSET: f32 = 18.;
const RISE: f32 = 10.;
const RISE_MS: u64 = 120;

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
                        color: Some(alpha(palette.accent_graphic, 1.)),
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
            row.bg(rgb(palette.sheet))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
        .when(!active, |row| {
            row.hover(move |style| style.bg(rgb(palette.sheet)))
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
        let width = (f32::from(viewport.width) - 48.).min(WIDTH);
        let height = (f32::from(viewport.height) - 120.).clamp(320., 560.);
        let body = self.models_panel(palette, window, cx);
        let sheet = div()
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
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.hover))
            .shadow(lifted(palette))
            .child(body);
        self.sheet_over_scrim(sheet, "models", Action::CloseModels, animate, palette)
    }

    fn sheet_over_scrim(
        &self,
        sheet: Stateful<Div>,
        id: &'static str,
        close: Action,
        animate: bool,
        palette: ShellPalette,
    ) -> AnyElement {
        let sheet = if animate {
            sheet
                .with_animation(
                    format!("{id}-sheet-in"),
                    Animation::new(Duration::from_millis(RISE_MS)).with_easing(ease_out_quint()),
                    move |element, delta| {
                        element
                            .relative()
                            .top(px(RISE * (1. - delta)))
                            .opacity(delta)
                    },
                )
                .into_any_element()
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
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                mono()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.accent_graphic))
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
                mono()
                    .id(format!("palette-group-{}", group.label()))
                    .scene_probe(&format!("palette-group-{}", group.label()))
                    .flex_none()
                    .px(px(INSET))
                    .pt(px(if position == 0 { 6. } else { 4. }))
                    .pb_1()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.tertiary_ink))
                    .child(group.label().to_uppercase()),
            );
            for action in rows {
                list = list.child(self.palette_row(action, index == active, palette));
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
                            .child("No matching commands"),
                    )
                    .child(
                        mono()
                            .text_size(px(12.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("nothing matches “{}”", query.trim())),
                    ),
            );
        }
        let sheet = div()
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
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.hover))
            .shadow(lifted(palette))
            .child(search)
            .child(list);
        self.sheet_over_scrim(sheet, "palette", Action::Palette, animate, palette)
    }
}
