use std::{rc::Rc, sync::Arc};

use gpui::{
    Div, FontFeatures, FontWeight, IntoElement, ParentElement, Stateful, Styled, canvas, div,
    point, prelude::*, px, rgb,
};

use crate::presentation::{ShellPalette, tokens};

pub(super) const MONO: &str = crate::fonts::MONO_FAMILY;
pub(super) const SERIF: &str = crate::fonts::SANS_FAMILY;
use crate::gpui_host::shell;

pub(super) use shell::{lifted, paper_shadow as raised};

pub(super) fn tabular<T: Styled>(element: T) -> T {
    element.font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
}

pub(super) fn reveal(delta: f32) -> f32 {
    1. - (1. - delta).powi(5)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Glyph {
    ChevronRight,
    ChevronDown,
    Terminal,
}

pub(super) fn glyph(glyph: Glyph, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let p = |x: f32, y: f32| origin + point(px(x), px(y));
            let mut path = gpui::PathBuilder::stroke(px(1.4));
            match glyph {
                Glyph::ChevronRight => {
                    path.move_to(p(6., 3.5));
                    path.line_to(p(10.5, 8.));
                    path.line_to(p(6., 12.5));
                }
                Glyph::ChevronDown => {
                    path.move_to(p(3.5, 6.));
                    path.line_to(p(8., 10.5));
                    path.line_to(p(12.5, 6.));
                }
                Glyph::Terminal => {
                    path.move_to(p(2.5, 4.5));
                    path.line_to(p(6.5, 8.));
                    path.line_to(p(2.5, 11.5));
                    path.move_to(p(8., 12.));
                    path.line_to(p(13.5, 12.));
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(16.))
    .flex_none()
}

pub(super) fn dot(color: u32, diameter: f32) -> Div {
    div()
        .flex_none()
        .size(px(diameter))
        .rounded_full()
        .bg(rgb(color))
}

/// A page head: the section label in secondary ink over one clear page title, with the
/// cobalt title rule on the leading edge.
pub(crate) fn page_title(kicker: &str, title: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(tokens::TIGHT))
        .border_l_2()
        .border_color(rgb(palette.accent_graphic))
        .pl(px(tokens::INSET))
        .child(
            div()
                .text_size(px(tokens::LABEL.size))
                .line_height(px(tokens::LABEL.line))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.secondary_ink))
                .child(kicker.to_owned()),
        )
        .child(
            div()
                .id(gpui::SharedString::from(format!("page-title-{title}")))
                .role(gpui::Role::Heading)
                .aria_label(title.to_owned())
                .font_family(SERIF)
                .text_size(px(tokens::PAGE_TITLE.size))
                .line_height(px(tokens::PAGE_TITLE.line))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(palette.ink))
                .child(title.to_owned()),
        )
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Tone {
    Quiet,
    Primary,
    Danger,
}

/// An action. `Quiet` is accent text and `Danger` danger text, both with no frame or fill;
/// `Primary` is the one solid cobalt control of a page head.
pub(super) fn pill(
    id: String,
    label: &str,
    tone: Tone,
    height: f32,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    pill_with_context(
        id,
        label,
        tone,
        height,
        palette,
        Rc::new(move |_| activate()),
    )
}

pub(super) fn pill_with_context(
    id: String,
    label: &str,
    tone: Tone,
    height: f32,
    palette: ShellPalette,
    activate: Rc<dyn Fn(&mut gpui::App)>,
) -> Stateful<Div> {
    let ink = match tone {
        Tone::Quiet => palette.current_ink,
        Tone::Primary => palette.on_accent,
        Tone::Danger => palette.danger_ink,
    };
    use crate::gpui_host::icons::{self, Icon};
    let glyph = match id.as_str() {
        "projects-refresh" | "team-refresh" | "usage-refresh" => Some(Icon::Refresh),
        "projects-new" | "projects-create" | "team-more" => Some(Icon::Plus),
        "projects-create-cancel" => Some(Icon::Close),
        id if id.starts_with("retry-project-board-") => Some(Icon::Refresh),
        _ => None,
    };
    let compact = glyph == Some(Icon::Refresh);
    let body = div()
        .flex()
        .items_center()
        .gap_2()
        .children(glyph.map(|symbol| icons::icon(symbol, tokens::ICON_ROW, ink)))
        .when(!compact, |body| body.child(label.to_owned()));
    super::action_button_with_context(id, body, label.to_owned(), None, activate)
        .when(compact, |button| {
            button.tooltip(icons::hint(label, palette))
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(height))
        .px(px(tokens::RELATED))
        .py_0()
        .rounded(px(tokens::RADIUS_CONTROL))
        .text_size(px(tokens::BODY.size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(ink))
        .map(|button| {
            if tone == Tone::Primary {
                button
                    .px(px(tokens::GROUP))
                    .bg(rgb(palette.accent_solid))
                    .border_color(rgb(palette.accent_solid))
                    .shadow(shell::accent_glow(palette, 0.22))
                    .hover(move |style| {
                        style
                            .bg(rgb(palette.accent_solid_hover))
                            .shadow(shell::accent_glow(palette, 0.4))
                    })
            } else {
                button.hover(move |style| crate::gpui_host::shell::raise(style, palette))
            }
        })
}

type SegmentOption<'a> = (&'a str, String, bool, Rc<dyn Fn(&mut gpui::App)>);

/// A text switch: plain options; the selected one takes the tonal selection fill, accent ink
/// and a 2pt accent edge along its baseline.
pub(crate) fn segmented(
    id: &str,
    options: Vec<SegmentOption<'_>>,
    height: f32,
    palette: ShellPalette,
) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::TIGHT))
        .children(options.into_iter().map(|(key, label, selected, activate)| {
            let body = div().child(label.clone());
            super::action_button_with_context(
                format!("{id}-{key}"),
                body,
                label,
                Some(selected),
                activate,
            )
            .flex()
            .items_center()
            .justify_center()
            .h(px(height))
            .px(px(tokens::RELATED))
            .py_0()
            .rounded(px(tokens::RADIUS_DETAIL))
            .border_0()
            .border_b_2()
            .text_size(px(tokens::BODY.size))
            .border_color(if selected {
                rgb(palette.accent_graphic).into()
            } else {
                gpui::transparent_black()
            })
            .text_color(rgb(if selected {
                palette.current_ink
            } else {
                palette.secondary_ink
            }))
            .when(!selected, |button| {
                button.hover(move |style| style.text_color(rgb(palette.ink)))
            })
        }))
}

/// A tag in its tone's ink, never a filled chip.
pub(super) fn chip(text: &str, tone: Tone, palette: ShellPalette) -> Div {
    let ink = match tone {
        Tone::Primary => palette.current_ink,
        Tone::Quiet => palette.secondary_ink,
        Tone::Danger => palette.danger_ink,
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .text_color(rgb(ink))
        .text_size(px(tokens::LABEL.size))
        .line_height(px(tokens::LABEL.line))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.to_owned())
}

pub(super) fn sheet_card(palette: ShellPalette) -> Div {
    shell::paper(div().relative().flex().flex_col().min_w_0(), palette)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Status {
    Running,
    Waiting,
    Done,
    Failed,
    Quiet,
}

/// A state label: a dot and a semibold word in the state's ink, never a filled chip.
pub(super) fn status_label(label: &str, status: Status, palette: ShellPalette) -> Div {
    let (dot_color, ink) = match status {
        Status::Running => (palette.accent_graphic, palette.current_ink),
        Status::Waiting => (palette.warning_graphic, palette.warning_ink),
        Status::Done => (palette.success_graphic, palette.success_ink),
        Status::Failed => (palette.danger_graphic, palette.danger_ink),
        Status::Quiet => (palette.secondary_ink, palette.secondary_ink),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(22.))
        .text_color(rgb(ink))
        .text_size(px(tokens::LABEL.size))
        .line_height(px(tokens::LABEL.line))
        .font_weight(FontWeight::SEMIBOLD)
        .child(dot(dot_color, 6.))
        .child(label.to_owned())
}

pub(super) fn status_chip(id: &str, label: &str, status: Status, palette: ShellPalette) -> Div {
    let (well, dot_color, ink) = match status {
        Status::Running => (palette.current, palette.accent_graphic, palette.current_ink),
        Status::Waiting => (
            palette.warning_tonal,
            palette.warning_graphic,
            palette.warning_ink,
        ),
        Status::Done => (
            palette.success_tonal,
            palette.success_graphic,
            palette.success_ink,
        ),
        Status::Failed => (
            palette.danger_tonal,
            palette.danger_graphic,
            palette.danger_ink,
        ),
        Status::Quiet => (palette.recess, palette.secondary_ink, palette.secondary_ink),
    };
    let mark = if status == Status::Running {
        crate::gpui_host::motion::breathe(
            dot(dot_color, 6.),
            gpui::ElementId::Name(format!("chip-{id}").into()),
            Some(dot_color),
        )
    } else {
        dot(dot_color, 6.).into_any_element()
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(22.))
        .px_2()
        .rounded_full()
        .bg(rgb(well))
        .text_color(rgb(ink))
        .text_size(px(tokens::LABEL.size))
        .line_height(px(tokens::LABEL.line))
        .font_weight(FontWeight::SEMIBOLD)
        .child(mark)
        .child(label.to_owned())
}

pub(super) fn stat_label(text: &str, palette: ShellPalette) -> Div {
    div()
        .text_size(px(tokens::LABEL.size))
        .line_height(px(tokens::LABEL.line))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.secondary_ink))
        .child(text.to_owned())
}

/// An agent's name as text: a diamond and the bold name in the agent's hue, never a pill.
pub(super) fn agent_name(author: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .text_size(px(tokens::BODY.size))
        .line_height(px(tokens::BODY.line))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.current_ink))
        .child(div().text_size(px(10.)).child("◆"))
        .child(crate::view::safe_text(author))
}

/// The selection of a master-detail page: each row keeps its own focus handle, a click or
/// Enter selects a row and Up and Down move both selection and focus. Selecting reads and
/// sends nothing; the detail renders from data the page already holds.
pub(super) struct MasterList {
    selection: gpui::Entity<Option<String>>,
    keys: Rc<Vec<String>>,
    pub(super) focus: Rc<Vec<gpui::FocusHandle>>,
    pub(super) selected: usize,
}

type ListSelection = Rc<dyn Fn(&str)>;

impl MasterList {
    pub(super) fn new(
        scope: &str,
        keys: Vec<String>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Self {
        Self::with_initial(scope, keys, None, window, cx)
    }

    pub(super) fn with_initial(
        scope: &str,
        keys: Vec<String>,
        initial: Option<String>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Self {
        let selection = window.use_keyed_state(
            gpui::SharedString::from(format!("{scope}-selected")),
            cx,
            |_, _| initial,
        );
        let selected = selection
            .read(cx)
            .as_ref()
            .and_then(|key| keys.iter().position(|candidate| candidate == key))
            .unwrap_or(0);
        let focus = keys
            .iter()
            .map(|key| {
                window
                    .use_keyed_state(
                        gpui::SharedString::from(format!("{scope}-focus-{key}")),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone()
            })
            .collect();
        Self {
            selection,
            keys: Rc::new(keys),
            focus: Rc::new(focus),
            selected,
        }
    }

    pub(super) fn select(&self, index: usize) -> Rc<dyn Fn(&mut gpui::App)> {
        self.select_and_notify(index, None)
    }

    pub(super) fn select_and_notify(
        &self,
        index: usize,
        notify: Option<ListSelection>,
    ) -> Rc<dyn Fn(&mut gpui::App)> {
        let selection = self.selection.clone();
        let key = self.keys[index].clone();
        Rc::new(move |cx| {
            selection.update(cx, |selected, cx| {
                *selected = Some(key.clone());
                cx.notify();
            });
            if let Some(notify) = &notify {
                notify(&key);
            }
        })
    }

    pub(super) fn on_key(
        &self,
    ) -> impl Fn(&gpui::KeyDownEvent, &mut gpui::Window, &mut gpui::App) + 'static {
        self.on_key_and_notify(None, None)
    }

    pub(super) fn on_key_and_notify(
        &self,
        notify: Option<ListSelection>,
        scroll: Option<gpui::ScrollHandle>,
    ) -> impl Fn(&gpui::KeyDownEvent, &mut gpui::Window, &mut gpui::App) + 'static {
        let (selection, keys, focus) = (
            self.selection.clone(),
            self.keys.clone(),
            self.focus.clone(),
        );
        move |event, window, cx| {
            if event.keystroke.modifiers.modified() || keys.is_empty() {
                return;
            }
            let current = selection
                .read(cx)
                .as_ref()
                .and_then(|key| keys.iter().position(|candidate| candidate == key))
                .unwrap_or(0);
            let target = match event.keystroke.key.as_str() {
                "up" => current.saturating_sub(1),
                "down" => (current + 1).min(keys.len() - 1),
                "home" => 0,
                "end" => keys.len() - 1,
                _ => return,
            };
            let key = keys[target].clone();
            selection.update(cx, |selected, cx| {
                *selected = Some(key.clone());
                cx.notify();
            });
            window.focus(&focus[target], cx);
            if let Some(scroll) = &scroll {
                scroll.scroll_to_item(target);
            }
            if let Some(notify) = &notify {
                notify(&key);
            }
            cx.stop_propagation();
        }
    }
}
