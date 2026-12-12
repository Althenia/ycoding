use std::{rc::Rc, sync::Arc};

use gpui::{
    BoxShadow, Div, FontFeatures, FontWeight, Hsla, IntoElement, ParentElement, Stateful, Styled,
    canvas, div, hsla, point, prelude::*, px, rgb, rgba,
};

use crate::presentation::ShellPalette;

pub(super) const MONO: &str = "Menlo";
pub(super) const SERIF: &str = "Geist Pixel";
const FOCUS_COBALT: u32 = 0x4f86f7;

pub(super) fn is_dark(palette: ShellPalette) -> bool {
    let [r, g, b] = [16, 8, 0].map(|shift| (palette.canvas >> shift) & 0xff);
    (r * 299 + g * 587 + b * 114) / 1000 < 128
}

fn shadow(alpha: f32, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 0., alpha),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

pub(super) fn raised(palette: ShellPalette) -> Vec<BoxShadow> {
    if is_dark(palette) {
        vec![shadow(0.42, 1., 2., 0.), shadow(0.36, 8., 24., 0.)]
    } else {
        vec![shadow(0.10, 1., 2., 0.), shadow(0.08, 8., 24., 0.)]
    }
}

pub(super) fn lifted(palette: ShellPalette) -> Vec<BoxShadow> {
    if is_dark(palette) {
        vec![shadow(0.5, 2., 3., 0.), shadow(0.5, 14., 32., 0.)]
    } else {
        vec![shadow(0.14, 2., 3., 0.), shadow(0.14, 14., 32., 0.)]
    }
}

pub(super) fn focus_ring() -> Vec<BoxShadow> {
    let cobalt = |alpha: f32| -> Hsla { rgba((FOCUS_COBALT << 8) | (alpha * 255.) as u32).into() };
    vec![
        BoxShadow {
            color: cobalt(1.),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.5),
            inset: false,
        },
        BoxShadow {
            color: cobalt(0.4),
            offset: point(px(0.), px(0.)),
            blur_radius: px(10.),
            spread_radius: px(1.5),
            inset: false,
        },
    ]
}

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

/// A page head: a spaced mono kicker over the regular serif page title.
pub(super) fn page_title(kicker: &str, title: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(rgb(palette.tertiary_ink))
                .child(kicker.to_uppercase()),
        )
        .child(
            div()
                .font_family(SERIF)
                .text_size(px(34.))
                .line_height(px(42.))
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
/// `Primary` is the one framed control of a page head: a hairline rectangle with ink text.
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
        Tone::Quiet => palette.accent_graphic,
        Tone::Primary => palette.ink,
        Tone::Danger => palette.danger_ink,
    };
    super::action_button_with_context(id, label.to_owned(), label.to_owned(), None, activate)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(height))
        .px_2()
        .py_0()
        .rounded(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(ink))
        .when(tone == Tone::Primary, |button| {
            button
                .px_4()
                .border_1()
                .border_color(rgb(palette.field_edge))
        })
        .hover(move |style| style.bg(rgb(palette.hover)))
}

type SegmentOption<'a> = (&'a str, String, bool, Rc<dyn Fn(&mut gpui::App)>);

/// A text switch: plain options, the selected one bold in accent ink over a 2pt accent
/// underline, never a filled track or segment.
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
        .gap_4()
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
            .px_0()
            .py_0()
            .rounded_none()
            .border_b_2()
            .text_size(px(13.))
            .border_color(if selected {
                rgb(palette.accent_graphic).into()
            } else {
                gpui::transparent_black()
            })
            .text_color(rgb(if selected {
                palette.accent_graphic
            } else {
                palette.secondary_ink
            }))
            .when(!selected, |button| {
                button.hover(move |style| style.text_color(rgb(palette.ink)))
            })
        }))
}

/// A mono tag in its tone's ink, never a filled chip.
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
        .font_family(MONO)
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.to_owned())
}

pub(super) fn sheet_card(palette: ShellPalette) -> Div {
    let highlight = if is_dark(palette) {
        hsla(0., 0., 1., 0.07)
    } else {
        hsla(0., 0., 1., 0.9)
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .min_w_0()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.sheet))
        .shadow(raised(palette))
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(10.))
                .right(px(10.))
                .h(px(1.))
                .rounded_full()
                .bg(highlight),
        )
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Status {
    Running,
    Waiting,
    Done,
    Failed,
    Quiet,
}

/// A state label: a dot and bold mono text in the state's ink, never a filled chip.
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
        .font_family(MONO)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(dot(dot_color, 6.))
        .child(label.to_owned())
}

pub(super) fn stat_label(text: &str, palette: ShellPalette) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(palette.secondary_ink))
        .child(text.to_uppercase())
}

/// An agent's name as text: a diamond and the bold name in the agent's hue, never a pill.
pub(super) fn agent_name(author: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .font_family(MONO)
        .text_size(px(13.))
        .line_height(px(20.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(palette.accent_graphic))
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

impl MasterList {
    pub(super) fn new(
        scope: &str,
        keys: Vec<String>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Self {
        let selection = window.use_keyed_state(
            gpui::SharedString::from(format!("{scope}-selected")),
            cx,
            |_, _| None::<String>,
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
        let selection = self.selection.clone();
        let key = self.keys[index].clone();
        Rc::new(move |cx| {
            selection.update(cx, |selected, cx| {
                *selected = Some(key.clone());
                cx.notify();
            })
        })
    }

    pub(super) fn on_key(
        &self,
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
                *selected = Some(key);
                cx.notify();
            });
            window.focus(&focus[target], cx);
            cx.stop_propagation();
        }
    }
}
