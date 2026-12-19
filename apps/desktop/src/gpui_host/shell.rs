use gpui::{
    Animation, BoxShadow, ElementId, FontWeight, Hsla, SharedString, Stateful, ease_out_quint,
    point,
};

use super::{
    icons::{Icon, icon},
    *,
};
use crate::{
    presentation::{ShellPalette, tokens},
    view::PageLabel,
};

const NAV_GAP: f32 = 2.;
const NAV_PAD: f32 = 4.;
const NAV_BORDER: f32 = 1.;
const TAB_WIDTH_MS: u64 = 280;
const SWITCHER_WIDTH: f32 = 380.;
const RECENT: usize = 3;
const STARTERS: [(&str, &str, &str); 4] = [
    ("Explain this repository", "Explain", "architecture"),
    ("Fix the failing test", "Fix a test", "diagnostics"),
    ("Review my diff", "Review", "working tree"),
    ("Plan the next release", "Plan", "spec & tasks"),
];

#[cfg(feature = "visual-fixture")]
thread_local! {
    static FIXED_CLOCK: std::cell::Cell<Option<(u32, u64)>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "visual-fixture")]
pub(crate) fn fix_clock(hour: u32, now_ms: u64) {
    FIXED_CLOCK.set(Some((hour, now_ms)));
}

fn local_hour() -> u32 {
    #[cfg(feature = "visual-fixture")]
    if let Some((hour, _)) = FIXED_CLOCK.get() {
        return hour;
    }
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut local) };
    local.tm_hour as u32
}

pub(super) fn now_ms() -> u64 {
    #[cfg(feature = "visual-fixture")]
    if let Some((_, now)) = FIXED_CLOCK.get() {
        return now;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

pub(crate) fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning.",
        12..=17 => "Good afternoon.",
        _ => "Good evening.",
    }
}

pub(crate) fn relative_time(now: u64, then: u64) -> Option<String> {
    const EPOCH_FLOOR: u64 = 1_000_000_000_000;
    if then < EPOCH_FLOOR || then > now {
        return None;
    }
    let seconds = (now - then) / 1000;
    Some(match seconds {
        0..=44 => "just now".into(),
        45..=3599 => format!("{} min ago", (seconds / 60).max(1)),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    })
}

pub(super) fn margin(width: f32) -> f32 {
    if width >= 1280. { 40. } else { 24. }
}

pub(crate) fn alpha(color: u32, opacity: f32) -> Hsla {
    let mut color: Hsla = rgb(color).into();
    color.a = opacity;
    color
}

fn elevation(palette: ShellPalette, level: tokens::Elevation, highlight: bool) -> Vec<BoxShadow> {
    let mut shadows: Vec<BoxShadow> = [level.contact, level.ambient]
        .into_iter()
        .map(|layer| BoxShadow {
            color: alpha(palette.terminal, layer.alpha),
            offset: point(px(0.), px(layer.lift)),
            blur_radius: px(layer.blur),
            spread_radius: px(layer.spread),
            inset: false,
        })
        .collect();
    if highlight {
        shadows.push(BoxShadow {
            color: alpha(0xffffff, level.highlight),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        });
    }
    shadows
}

pub(super) fn raised(palette: ShellPalette) -> Vec<BoxShadow> {
    elevation(palette, palette.raised(), false)
}

pub(super) fn lit_edge(palette: ShellPalette) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: alpha(0xffffff, palette.raised().highlight),
        offset: point(px(0.), px(1.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }]
}

pub(super) const GLASS_ALPHA: f32 = 0.88;

pub(super) fn glass_fill(palette: ShellPalette) -> Hsla {
    alpha(palette.sheet, GLASS_ALPHA)
}

pub(super) fn glass(palette: ShellPalette) -> Vec<BoxShadow> {
    elevation(palette, palette.overlay(), true)
}

pub(crate) fn lifted(palette: ShellPalette) -> Vec<BoxShadow> {
    elevation(palette, palette.overlay(), true)
}

pub(crate) fn hovered(palette: ShellPalette) -> Vec<BoxShadow> {
    elevation(palette, palette.hovered(), true)
}

pub(crate) fn nudged(palette: ShellPalette) -> Vec<BoxShadow> {
    let mut level = palette.hovered();
    level.ambient.alpha = 0.;
    elevation(palette, level, true)
}

pub(crate) fn raise(style: gpui::StyleRefinement, palette: ShellPalette) -> gpui::StyleRefinement {
    style.bg(rgb(palette.hover)).shadow(nudged(palette))
}

pub(crate) fn selected_glow(palette: ShellPalette) -> Vec<BoxShadow> {
    let mut layers = edge(palette.accent_line);
    layers.extend(accent_glow(palette, 0.28));
    layers
}

pub(crate) fn accent_glow(palette: ShellPalette, strength: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: alpha(palette.accent_graphic, strength),
        offset: point(px(0.), px(0.)),
        blur_radius: px(12.),
        spread_radius: px(0.),
        inset: false,
    }]
}

pub(crate) fn mix(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let start = ((from >> shift) & 0xff) as f32;
        let end = ((to >> shift) & 0xff) as f32;
        ((start + (end - start) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(crate) fn sheen(palette: ShellPalette) -> gpui::Background {
    let top = if palette.daylight() {
        mix(palette.sheet, palette.accent_graphic, 0.05)
    } else {
        mix(palette.sheet, palette.ink, 0.07)
    };
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(top), 0.),
        gpui::linear_color_stop(rgb(palette.sheet), 0.6),
    )
}

pub(crate) fn tonal_sheen(palette: ShellPalette) -> gpui::Background {
    gpui::linear_gradient(
        135.,
        gpui::linear_color_stop(rgb(mix(palette.current, palette.accent_graphic, 0.12)), 0.),
        gpui::linear_color_stop(rgb(palette.current), 0.7),
    )
}

pub(crate) const GATE_REST_BREATH: f32 = 0.5;

const GATE_LAYERS: [(f32, f32, f32); 3] = [(6., 0., 0.22), (14., 1., 0.13), (26., 2., 0.07)];

pub(crate) fn gate_glow(tone: u32, breath: f32) -> Vec<BoxShadow> {
    let level = 0.6 + 0.8 * breath;
    GATE_LAYERS
        .iter()
        .map(|(blur, spread, opacity)| BoxShadow {
            color: alpha(tone, (opacity * level).min(1.)),
            offset: point(px(0.), px(0.)),
            blur_radius: px(*blur),
            spread_radius: px(*spread),
            inset: false,
        })
        .collect()
}

pub(crate) fn gate_edge(palette: ShellPalette, breath: f32) -> u32 {
    let channel = |shift: u32| {
        let rest = ((palette.warning_graphic >> shift) & 0xff) as f32;
        let peak = ((palette.warning_solid_hover >> shift) & 0xff) as f32;
        ((rest + (peak - rest) * breath).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(crate) fn glow(palette: ShellPalette) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: alpha(palette.focus, 1.),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        },
        BoxShadow {
            color: alpha(palette.focus, 0.35),
            offset: point(px(0.), px(0.)),
            blur_radius: px(8.),
            spread_radius: px(2.),
            inset: false,
        },
    ]
}

pub(crate) fn edge(color: u32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: alpha(color, 1.),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }]
}

pub(crate) fn mono() -> Div {
    div().font_family("Menlo")
}

pub(crate) fn paper_shadow(palette: ShellPalette) -> Vec<BoxShadow> {
    elevation(palette, palette.raised(), true)
}

pub(crate) fn paper<E: Styled>(surface: E, palette: ShellPalette) -> E {
    surface
        .rounded(px(tokens::RADIUS_CARD))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(sheen(palette))
        .shadow(paper_shadow(palette))
}

pub(crate) fn overlay<E: Styled>(surface: E, palette: ShellPalette) -> E {
    paper(surface, palette).shadow(lifted(palette))
}

pub(crate) fn text_action(button: Stateful<Div>, palette: ShellPalette) -> Stateful<Div> {
    button
        .flex()
        .items_center()
        .min_h(px(tokens::CONTROL_SMALL))
        .px(px(tokens::RELATED))
        .py_0()
        .rounded(px(tokens::RADIUS_CONTROL))
        .text_size(px(tokens::BODY.size))
        .line_height(px(16.))
        .text_color(rgb(palette.current_ink))
        .border_1()
        .border_color(gpui::transparent_black())
        .hover(move |style| raise(style, palette))
        .active(move |style| style.bg(rgb(palette.selected)).shadow(Vec::new()))
        .focus_visible(move |style| style.border_color(rgb(palette.focus)).shadow(glow(palette)))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tone {
    Running,
    Waiting,
    Idle,
}

/// A state label: a dot and a semibold word in the tone's ink, never a filled chip.
pub(super) fn state_label(
    label: impl Into<SharedString>,
    tone: Tone,
    palette: ShellPalette,
) -> Div {
    let (ink, dot) = match tone {
        Tone::Running => (palette.current_ink, palette.accent_graphic),
        Tone::Waiting => (palette.warning_ink, palette.warning_graphic),
        Tone::Idle => (palette.secondary_ink, palette.tertiary_ink),
    };
    state_mark(label, ink, dot)
}

pub(super) fn state_mark(label: impl Into<SharedString>, ink: u32, dot: u32) -> Div {
    div()
        .flex()
        .flex_none()
        .min_w_0()
        .max_w_full()
        .items_center()
        .gap_1p5()
        .min_h(px(20.))
        .text_size(px(tokens::LABEL.size))
        .line_height(px(tokens::LABEL.line))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ink))
        .child(div().flex_none().size(px(8.)).rounded_full().bg(rgb(dot)))
        .child(div().min_w_0().child(label.into()))
}

pub(super) fn status_dot(tone: Tone, palette: ShellPalette, animate: bool, id: &str) -> AnyElement {
    let running = matches!(tone, Tone::Running);
    let dot = div().size(px(8.)).rounded_full();
    let color = if running {
        palette.accent_graphic
    } else {
        palette.tertiary_ink
    };
    if animate && running {
        super::motion::breathe(
            dot,
            ElementId::Name(format!("breathe-{id}").into()),
            Some(color),
        )
    } else {
        dot.bg(rgb(color)).into_any_element()
    }
}

/// The canonical branch Y of `assets/brand/ycoding-wordmark.svg` in its 256 viewBox: the left
/// arm, the right arm, the stem and the junction.
const BRAND_ARMS: [[(f32, f32); 4]; 3] = [
    [(40., 40.), (80., 40.), (128., 104.), (104., 136.)],
    [(176., 40.), (216., 40.), (152., 136.), (128., 104.)],
    [(104., 112.), (152., 112.), (152., 216.), (104., 216.)],
];
const WORDMARK: &str = "YCoding";

/// The brand mark at `size` points: the three limbs in the theme's green `accent-graphic` and
/// the junction in `accent-solid-hover`, so the mark keeps its contrast in both themes.
pub(crate) fn brand_mark(size: f32, palette: ShellPalette) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let scale = f32::from(bounds.size.width.min(bounds.size.height)) / 176.;
            let at = |(x, y): (f32, f32)| {
                bounds.origin + point(px((x - 40.) * scale), px((y - 40.) * scale))
            };
            let fill = |points: &[(f32, f32)], color: u32, window: &mut Window| {
                let mut path = gpui::PathBuilder::fill();
                path.move_to(at(points[0]));
                for &corner in &points[1..] {
                    path.line_to(at(corner));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            };
            for arm in &BRAND_ARMS {
                fill(arm, palette.accent_graphic, window);
            }
            let reach = 12. * std::f32::consts::SQRT_2;
            fill(
                &[
                    (128., 116. - reach),
                    (128. + reach, 116.),
                    (128., 116. + reach),
                    (128. - reach, 116.),
                ],
                palette.accent_solid_hover,
                window,
            );
        },
    )
    .flex_none()
    .size(px(size))
}

/// The brand mark and the `YCoding` wordmark.
pub(super) fn wordmark(palette: ShellPalette) -> Stateful<Div> {
    brand_lockup(palette).child(WORDMARK)
}

fn brand_lockup(palette: ShellPalette) -> Stateful<Div> {
    div()
        .id("wordmark")
        .scene_probe("wordmark")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .text_size(px(16.))
        .font_family("Geist Pixel")
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.accent_graphic))
        .aria_label(WORDMARK)
        .child(brand_mark(20., palette))
}

pub(super) fn status_dot_colored(color: u32, breathe: bool) -> AnyElement {
    let dot = div().flex_none().size(px(7.)).rounded_full();
    if breathe {
        super::motion::breathe(dot, ElementId::Name("top-bar-activity".into()), Some(color))
    } else {
        dot.bg(rgb(color)).into_any_element()
    }
}

#[derive(Clone, Copy)]
struct NavMetrics {
    widths: [f32; 3],
    text: f32,
    icons: bool,
    tab: f32,
}

fn nav_metrics(width: f32) -> NavMetrics {
    if width >= 1100. {
        NavMetrics {
            widths: [107.; 3],
            text: 14.,
            icons: true,
            tab: 32.,
        }
    } else if width > 590. {
        NavMetrics {
            widths: [87.; 3],
            text: 13.,
            icons: true,
            tab: 32.,
        }
    } else {
        NavMetrics {
            widths: [64., 64., 84.],
            text: 13.,
            icons: false,
            tab: 30.,
        }
    }
}

impl NavMetrics {
    fn starts(&self) -> [f32; 3] {
        let second = self.widths[0] + NAV_GAP;
        [0., second, second + self.widths[1] + NAV_GAP]
    }

    fn size(&self) -> (f32, f32) {
        let frame = 2. * (NAV_PAD + NAV_BORDER);
        (
            self.widths.iter().sum::<f32>() + 2. * NAV_GAP + frame,
            self.tab + frame,
        )
    }

    fn place(&self, position: f32) -> (f32, f32) {
        let starts = self.starts();
        let low = (position.floor() as usize).min(2);
        let high = (low + 1).min(2);
        let part = position - low as f32;
        (
            NAV_BORDER + NAV_PAD + starts[low] + (starts[high] - starts[low]) * part,
            self.widths[low] + (self.widths[high] - self.widths[low]) * part,
        )
    }
}

fn view_glyph(index: usize, color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let p = |x: f32, y: f32| origin + point(px(x), px(y));
            let mut path = gpui::PathBuilder::stroke(px(1.4));
            match index {
                0 => {
                    path.move_to(p(2., 3.));
                    path.line_to(p(14., 3.));
                    path.line_to(p(14., 13.));
                    path.line_to(p(2., 13.));
                    path.close();
                    path.move_to(p(6., 3.));
                    path.line_to(p(6., 13.));
                    path.move_to(p(10., 3.));
                    path.line_to(p(10., 13.));
                }
                1 => {
                    for (x, y, dx, dy) in [
                        (2., 5.5, 1., 1.),
                        (14., 5.5, -1., 1.),
                        (2., 10.5, 1., -1.),
                        (14., 10.5, -1., -1.),
                    ] {
                        path.move_to(p(x, y));
                        path.line_to(p(x, y - dy * 3.));
                        path.line_to(p(x + dx * 3.5, y - dy * 3.));
                    }
                }
                _ => {
                    let radii = point(px(5.5), px(5.5));
                    path.move_to(p(13.5, 8.));
                    path.arc_to(radii, px(0.), true, true, p(2.5, 8.));
                    path.arc_to(radii, px(0.), true, true, p(13.5, 8.));
                    path.move_to(p(8., 5.));
                    path.line_to(p(8., 8.));
                    path.line_to(p(10., 9.5));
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

pub(super) fn tab_target(key: &str, focused: usize, last: usize) -> Option<usize> {
    match key {
        "left" => Some(focused.saturating_sub(1)),
        "right" => Some((focused + 1).min(last)),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

fn roving(event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App) {
    match event.keystroke.key.as_str() {
        "right" | "down" => window.focus_next(cx),
        "left" | "up" => window.focus_prev(cx),
        _ => return,
    }
    cx.stop_propagation();
}

fn landing_motion(state: &State, animate: bool) -> bool {
    animate
        && view::visible(&state.sessions, state.connection.revision()).is_some_and(|page| {
            page.items
                .iter()
                .any(|row| row.status_known && row.running && !row.waiting)
        })
}

fn row_tone(row: &ui::SessionRow) -> Tone {
    if row.waiting {
        Tone::Waiting
    } else if row.running {
        Tone::Running
    } else {
        Tone::Idle
    }
}

pub(super) fn basename(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| view::safe_text(path), view::safe_text)
}

impl Desktop {
    pub(super) fn waiting_sessions(&self, state: &State) -> usize {
        view::displayable_at(&state.sessions, &state.connection).map_or(0, |(page, _)| {
            page.items.iter().filter(|row| row.waiting).count()
        })
    }

    pub(super) fn mirror_inputs(&self) -> bool {
        let mirror = self.appearance_dialog.is_some();
        #[cfg(feature = "visual-fixture")]
        let mirror = mirror || visual_fixture::mirror_composer();
        mirror
    }

    pub(super) fn set_atelier_view(&mut self, view: crate::atelier::View) {
        let index = |view| {
            crate::atelier::View::ALL
                .iter()
                .position(|candidate| *candidate == view)
                .unwrap_or_default()
        };
        let (from, to) = (index(self.atelier_view), index(view));
        if from != to {
            self.transcript_ui.dismiss_workspace();
            self.evidence.show(view);
            self.tab_slide = (from, to, self.tab_slide.2 + 1);
        }
        self.atelier_view = view;
    }

    pub(super) fn atelier_tab(&self) -> &FocusHandle {
        let index = crate::atelier::View::ALL
            .iter()
            .position(|view| *view == self.atelier_view)
            .unwrap_or_default();
        &self.atelier_tabs[index]
    }

    pub(super) fn close_switcher(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        self.atelier_switcher = false;
        if let Some(focus) = self.switcher_return.take() {
            window.focus(&focus, cx);
        }
    }

    pub(super) fn icon_button(
        &self,
        id: &str,
        label: &str,
        glyph: Icon,
        palette: ShellPalette,
        action: Action,
    ) -> Stateful<Div> {
        let tx = self.sender.clone();
        gpui_view::action_button_with_body(
            id.into(),
            icon(glyph, 16., palette.ink),
            label.into(),
            None,
            Rc::new(move || {
                let _ = tx.try_send(action.clone());
            }),
        )
        .tooltip(super::icons::hint(label, palette))
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(36.))
        .p_0()
        .rounded(px(6.))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(glow(palette)))
    }

    fn view_tabs(&self, palette: ShellPalette, width: f32) -> Stateful<Div> {
        let nav = nav_metrics(width);
        let (outer_width, outer_height) = nav.size();
        let current = crate::atelier::View::ALL
            .iter()
            .position(|view| *view == self.atelier_view)
            .unwrap_or_default();
        let filled = div()
            .absolute()
            .top(px(NAV_BORDER + NAV_PAD))
            .h(px(nav.tab))
            .rounded(px(9.))
            .border_1()
            .border_color(alpha(palette.accent_line, 0.45))
            .bg(rgb(palette.sheet))
            .shadow({
                let mut shadow = lit_edge(palette);
                shadow.push(
                    BoxShadow::new(px(0.), px(2.), alpha(0x000000, 0.13)).blur_radius(px(4.)),
                );
                shadow
            });
        let filled = self.tab_glide.toward(current as f32).apply_split(
            filled.debug_selector(|| "atelier-tab-indicator".into()),
            "atelier-tab-slide",
            (
                std::time::Duration::from_millis(tokens::TAB_GLIDE_MS),
                std::time::Duration::from_millis(TAB_WIDTH_MS),
            ),
            tokens::REFERENCE_CURVE,
            move |element, position, resize| {
                element
                    .left(px(nav.place(position).0))
                    .w(px(nav.place(resize).1))
            },
        );
        let handles = self.atelier_tabs.clone();
        let tx = self.sender.clone();
        let mut buttons = div()
            .absolute()
            .top(px(NAV_BORDER + NAV_PAD))
            .left(px(NAV_BORDER + NAV_PAD))
            .flex()
            .items_center()
            .gap(px(NAV_GAP));
        for (index, mode) in crate::atelier::View::ALL.into_iter().enumerate() {
            let selected = index == current;
            let tx = self.sender.clone();
            let ink = if selected {
                palette.ink
            } else {
                palette.secondary_ink
            };
            buttons = buttons.child(
                gpui_view::action_button_with_body(
                    format!("atelier-view-{}", mode.label()),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(if width >= 1100. { 8. } else { 6. }))
                        .when(nav.icons, |body| {
                            body.child(view_glyph(
                                index,
                                if selected {
                                    palette.accent_graphic
                                } else {
                                    ink
                                },
                            ))
                        })
                        .child(mode.label()),
                    mode.label().into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::AtelierTab(index));
                    }),
                )
                .role(Role::Tab)
                .aria_selected(selected)
                .aria_keyshortcuts(format!("Meta+{}", index + 1))
                .track_focus(&self.atelier_tabs[index])
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .w(px(nav.widths[index]))
                .h(px(nav.tab))
                .p_0()
                .rounded(px(9.))
                .font_family("Geist Pixel")
                .text_size(px(nav.text))
                .font_weight(if selected {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(ink))
                .when(!selected, |tab| {
                    tab.hover(move |style| {
                        style.bg(rgb(palette.hover)).text_color(rgb(palette.ink))
                    })
                })
                .focus_visible(move |style| style.shadow(glow(palette))),
            );
        }
        div()
            .id("atelier-views")
            .role(Role::TabList)
            .aria_label("Session view")
            .relative()
            .flex_none()
            .w(px(outer_width))
            .h(px(outer_height))
            .on_key_down(move |event, window, cx| {
                let Some(focused) = handles.iter().position(|handle| handle.is_focused(window))
                else {
                    return;
                };
                let Some(next) = tab_target(&event.keystroke.key, focused, handles.len() - 1)
                else {
                    return;
                };
                let _ = tx.try_send(Action::AtelierTab(next));
                cx.stop_propagation();
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(13.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.recess)),
            )
            .child(filled)
            .child(buttons)
    }

    pub(super) fn top_bar(
        &self,
        state: &State,
        palette: ShellPalette,
        width: f32,
        header: f32,
        animate: bool,
    ) -> Stateful<Div> {
        let session = state.chat.session.as_ref().filter(|_| {
            state.page == Page::Chat && state.dot_thread.is_none() && self.system.is_none()
        });
        let chat = state.page == Page::Chat && self.system.is_none();
        let title = match (&state.dot_thread, session) {
            _ if self.system.is_some() => self.system.map(|tab| tab.page().to_owned()),
            (Some(dot), _) if chat => Some(view::safe_text(dot.title())),
            (None, Some(row)) => Some(view::safe_text(&row.title)),
            _ if chat => Some("Sessions".to_owned()),
            _ => Some(state.page.label().to_owned()),
        };
        let workspace = session
            .and_then(|row| row.directory.as_deref())
            .or(self.draft.directory.as_deref().filter(|_| chat))
            .map(basename);
        let connected = state.connection.revision().is_some();
        let waiting = self.waiting_sessions(state);
        let attention = waiting > 0 || session.is_some_and(|row| row.waiting);
        let compact = width < 1100.;
        let narrow = width < 900.;
        let tight = width < 520.;
        let tabs_fit = width >= 400.;
        let tx = self.sender.clone();
        let switcher = gpui_view::action_button_with_body(
            "toggle-switcher".into(),
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(14.))
                .when_some(
                    workspace.filter(|_| session.is_some() && !tight),
                    |row, workspace| {
                        row.child(
                            div()
                                .flex_none()
                                .max_w(px(if compact { 76. } else { 160. }))
                                .truncate()
                                .font_family("Menlo")
                                .text_size(px(11.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(workspace),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(palette.tertiary_ink))
                                .child("/"),
                        )
                    },
                )
                .when_some(title, |row, title| {
                    row.child(
                        div()
                            .min_w(px(if tight { 0. } else { 48. }))
                            .max_w(px(if compact { 200. } else { 320. }))
                            .truncate()
                            .font_weight(if session.is_some() {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(rgb(palette.ink))
                            .child(title),
                    )
                })
                .when(attention, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(rgb(palette.warning_graphic)),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("▾"),
                ),
            "Sessions and navigation".into(),
            Some(self.atelier_switcher),
            Rc::new(move || {
                let _ = tx.try_send(Action::ToggleSwitcher);
            }),
        )
        .flex()
        .items_center()
        .flex_shrink(1.)
        .min_w_0()
        .h(px(32.))
        .px_2()
        .py_0()
        .rounded(px(6.))
        .aria_expanded(self.atelier_switcher)
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(glow(palette)));
        let bell_action = if session.is_some_and(|row| row.waiting) {
            Action::Pane(Pane::Requests)
        } else if session.is_some() {
            Action::Companion(companion::Action::Show(crate::companion::Tab::Review))
        } else {
            Action::Waiting
        };
        let failed = matches!(state.connection.phase, ui::ConnectionPhase::Failed(_));
        let (activity, activity_ink, dot) = if !connected {
            (
                view::connection_activity(&state.connection).to_owned(),
                if failed {
                    palette.danger_ink
                } else {
                    palette.warning_ink
                },
                if failed {
                    palette.danger_graphic
                } else {
                    palette.warning_graphic
                },
            )
        } else if attention {
            (
                "needs you".to_owned(),
                palette.warning_ink,
                palette.warning_graphic,
            )
        } else if session.is_some_and(|row| row.running) {
            (
                "Running".to_owned(),
                palette.current_ink,
                palette.accent_graphic,
            )
        } else {
            (
                "idle".to_owned(),
                palette.secondary_ink,
                palette.tertiary_ink,
            )
        };
        let tx = self.sender.clone();
        let connection_well = (!connected).then_some(if failed {
            (palette.danger_tonal, palette.danger_graphic)
        } else {
            (palette.warning_tonal, palette.warning_graphic)
        });
        let bell = gpui_view::action_button_with_body(
            "atelier-bell".into(),
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(tokens::LABEL.size))
                .child(status_dot_colored(
                    dot,
                    animate
                        && connected
                        && !attention
                        && session.is_some_and(|row| row.status_known && row.running),
                ))
                .when(!tight, |bell| {
                    bell.child(
                        div()
                            .max_w(px(240.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(activity_ink))
                            .child(activity.clone()),
                    )
                }),
            match (connected, tight) {
                (true, false) => "Requests and notifications".into(),
                (true, true) => format!("{activity}. Requests and notifications"),
                (false, _) => view::connection_status(&state.connection),
            },
            None,
            Rc::new(move || {
                let _ = tx.try_send(bell_action.clone());
            }),
        )
        .flex()
        .items_center()
        .flex_none()
        .h(px(tokens::CONTROL_DENSE))
        .px(px(tokens::RELATED))
        .py_0()
        .rounded(px(tokens::RADIUS_CONTROL))
        .when_some(connection_well, |bell, (well, edge)| {
            bell.bg(rgb(well)).border_color(rgb(edge))
        })
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(glow(palette)));
        let execution = self
            .current_companion_policy()
            .filter(|_| session.is_some())
            .map(|policy| {
                let sandboxed = policy.execution == ui::ExecutionMode::Sandboxed;
                let label = policy.execution.label();
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    "atelier-execution".into(),
                    div()
                        .text_size(px(tokens::LABEL.size))
                        .text_color(rgb(if sandboxed {
                            palette.success_ink
                        } else {
                            palette.warning_ink
                        }))
                        .when(!sandboxed, |text| text.font_weight(FontWeight::SEMIBOLD))
                        .child(label.to_lowercase()),
                    format!("Execution mode: {label}"),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Companion(companion::Action::Show(
                            crate::companion::Tab::Context,
                        )));
                    }),
                )
                .flex()
                .items_center()
                .flex_none()
                .h(px(32.))
                .px_2()
                .py_0()
                .rounded(px(6.))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(glow(palette)))
            });
        // Root R6: an unreported cost is left out rather than shown as zero.
        let cost = session
            .and_then(|_| view::displayable(&state.chat.cost, &state.connection))
            .filter(|spend| spend.amount().is_some())
            .map(|spend| {
                mono()
                    .scene_probe("top-bar-cost")
                    .flex_none()
                    .px_1()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(spend.label())
            });
        let side = || {
            div()
                .flex()
                .items_center()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
        };
        div()
            .id("main-header")
            .scene_probe("main-header")
            .h(px(header))
            .px(px(tokens::GROUP))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(if compact {
                tokens::RELATED
            } else {
                tokens::GROUP
            }))
            .relative()
            .bg(rgb(palette.chrome))
            .shadow(lit_edge(palette))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgb(palette.divider)),
            )
            .child(
                side()
                    .gap(px(if compact { 6. } else { 12. }))
                    .overflow_hidden()
                    .child(if tight {
                        brand_lockup(palette)
                    } else {
                        wordmark(palette)
                    })
                    .when(!tight, |side| {
                        side.child(
                            div()
                                .flex_none()
                                .text_color(rgb(palette.tertiary_ink))
                                .child("/"),
                        )
                    })
                    .child(switcher),
            )
            .when(
                tabs_fit
                    && (session.is_some()
                        || (chat && state.dot_thread.is_none() && !state.chat.outbox.is_empty())),
                |bar| bar.child(self.view_tabs(palette, width)),
            )
            .child(
                side()
                    .when(narrow, |side| side.flex_none())
                    .justify_end()
                    .gap(px(if compact { 4. } else { 8. }))
                    .child(match (failed, attention && connected) {
                        (true, _) => super::motion::feedback(
                            bell,
                            format!("atelier-bell-failed-{activity}"),
                            super::motion::Settle::Failure,
                            palette,
                            tokens::RADIUS_CONTROL,
                        ),
                        (false, true) => super::motion::feedback(
                            bell,
                            "atelier-bell-needs-you",
                            super::motion::Settle::Attention,
                            palette,
                            tokens::RADIUS_CONTROL,
                        ),
                        _ => bell.into_any_element(),
                    })
                    .children(cost.filter(|_| !narrow))
                    .children(execution.filter(|_| !narrow))
                    .when(session.is_some() && self.atelier_workspace(), |side| {
                        side.child(self.panel_controls(width, palette))
                    }),
            )
    }

    pub(super) fn session_strip(&self, state: &State, palette: ShellPalette) -> Option<Div> {
        if state.page != Page::Chat {
            return None;
        }
        let dot = state.dot_thread.as_ref();
        let parent = (self.opening_session.is_none() && dot.is_none())
            .then(|| {
                let session = state.chat.session.as_ref()?;
                let parent_id = session.parent_id.clone()?;
                (state.chat.selected_session.as_ref() == Some(&session.id))
                    .then(|| (crate::companion::Owner::current(state), parent_id))
            })
            .flatten()
            .filter(|(owner, _)| {
                owner.is_some()
                    || matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting)
            });
        let project = state
            .project_home
            .conversation
            .as_ref()
            .filter(|_| dot.is_none());
        if dot.is_none() && parent.is_none() && project.is_none() {
            return None;
        }
        let mut strip = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .child(div().flex_1());
        if let Some(group) = project {
            strip = strip.child(text_action(
                self.button(
                    "return-to-project-home",
                    "Back to Project home",
                    None,
                    Action::Intent(Intent::SelectProject(group.clone())),
                ),
                palette,
            ));
        }
        if let Some(dot) = dot {
            let status = dot
                .thread
                .as_ref()
                .and_then(|summary| summary.status_label());
            let active_turn = dot.active_turn_id().map(str::to_owned);
            let thread_id = dot.thread_id.clone();
            let title = dot.title();
            let is_pinned = state.pinned_dot_threads.iter().any(|id| id == &thread_id);
            let is_archived = state.archived_dot_threads.iter().any(|id| id == &thread_id);
            strip = strip
                .child(gpui_view::dot_thread_badge(
                    "header-dot-thread-badge",
                    palette,
                ))
                .when_some(status, |strip, status| {
                    strip.child(gpui_view::dot_status_badge(
                        "header-dot-thread-status",
                        status,
                        palette,
                    ))
                })
                .child(
                    self.button(
                        "dot-thread-pin",
                        if is_pinned { "Unpin" } else { "Pin" },
                        Some(is_pinned),
                        Action::Intent(Intent::PinDotThread {
                            thread_id: thread_id.clone(),
                            pinned: !is_pinned,
                        }),
                    )
                    .flex_none()
                    .aria_label(view::dot_thread_pin_label(title, is_pinned)),
                )
                .child(
                    self.button(
                        "dot-thread-archive",
                        if is_archived { "Unarchive" } else { "Archive" },
                        Some(is_archived),
                        Action::Intent(Intent::ArchiveDotThread {
                            thread_id: thread_id.clone(),
                            archived: !is_archived,
                        }),
                    )
                    .flex_none()
                    .aria_label(view::dot_thread_archive_label(title, is_archived)),
                )
                .child(
                    self.button(
                        "dot-thread-refresh",
                        if dot.loading {
                            "Refreshing…"
                        } else {
                            "Refresh"
                        },
                        None,
                        Action::Intent(Intent::RefreshDotThread),
                    )
                    .flex_none(),
                )
                .when_some(active_turn, |strip, turn_id| {
                    strip.child(if dot.interrupting {
                        disabled("Interrupting…").into_any_element()
                    } else {
                        self.button(
                            "dot-thread-interrupt",
                            "Interrupt",
                            None,
                            Action::Intent(Intent::InterruptDotThread {
                                thread_id: thread_id.clone(),
                                turn_id,
                            }),
                        )
                        .flex_none()
                        .text_color(rgb(palette.danger_graphic))
                        .into_any_element()
                    })
                });
        }
        if let Some((owner, parent_id)) = parent {
            strip = strip.child(if let Some(owner) = owner {
                self.button(
                    "chat-parent-session",
                    "Parent Session",
                    None,
                    Action::Companion(companion::Action::Navigate(
                        owner,
                        crate::companion::SessionNavigation::Parent(parent_id),
                    )),
                )
                .flex_none()
                .aria_label("Open parent Session")
            } else {
                gpui_view::disabled_button(
                    "chat-parent-session".into(),
                    "Parent Session",
                    "Open parent Session".into(),
                )
                .flex_none()
            });
        }
        Some(strip)
    }

    pub(super) fn session_directory(
        &mut self,
        state: &State,
        palette: ShellPalette,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
        compact: bool,
    ) -> Div {
        let connected = state.connection.revision().is_some();
        let reconnecting = matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting);
        let search = if self.mirror_inputs() {
            div()
                .text_size(px(13.))
                .text_color(rgb(palette.tertiary_ink))
                .child("Search sessions")
                .into_any_element()
        } else {
            self.field(
                "sessions-search",
                "Search sessions",
                "",
                Some(Action::Search),
                window,
                cx,
            )
        };
        let mut list = div()
            .id("session-rail")
            .scene_probe("session-list")
            .role(Role::Group)
            .aria_label("Sessions")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .px_3()
            .overflow_y_scroll();
        let mut filters = div().flex().items_center().gap_2().px_4().pb_2();
        match view::displayable_at(&state.sessions, &state.connection) {
            Some((page, actionable)) => {
                let rail = view::rail(&page.items, self.searched, self.rail_filter);
                for button in view::filter_buttons(&rail, self.rail_filter) {
                    let tx = self.sender.clone();
                    let filter = button.filter;
                    filters = filters.child(
                        gpui_view::action_button(
                            format!("session-filter-{}", button.filter.label()),
                            button
                                .text
                                .replace("Wait ", "Waiting ")
                                .replace("Run ", "Running "),
                            button.label,
                            Some(button.pressed),
                            Rc::new(move || {
                                let _ = tx.try_send(Action::Filter(filter));
                            }),
                        )
                        .px_1()
                        .py_0()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .font_weight(if button.pressed {
                            FontWeight::BOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(rgb(if button.pressed {
                            palette.current_ink
                        } else {
                            palette.secondary_ink
                        })),
                    );
                }
                if let Some(empty) = rail.empty {
                    list = list.child(
                        div()
                            .p_3()
                            .text_size(px(13.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(empty),
                    );
                }
                for section in rail.sections {
                    list = list.child(
                        div()
                            .px_2()
                            .pt_3()
                            .pb_1()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(section.key.label().to_uppercase()),
                    );
                    for entry in section.entries {
                        list = list.child(self.switcher_row(
                            state,
                            entry.row,
                            entry.label.clone(),
                            actionable,
                            palette,
                            animate,
                            compact,
                        ));
                    }
                }
                if let Some(archived) = rail.archived {
                    list = list.child(
                        div()
                            .px_2()
                            .pt_2()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(archived),
                    );
                }
                if let Some((loaded, more)) =
                    view::rail_footer(rail.counts[0].1, page.next.is_some(), false)
                    && let Some(cursor) = &page.next
                {
                    list = list.child(
                        div()
                            .px_2()
                            .pt_2()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(loaded),
                    );
                    list = list.child(if let Some(revision) = actionable {
                        self.button(
                            "more-sessions",
                            more,
                            None,
                            Action::Intent(Intent::MoreSessions {
                                revision,
                                cursor: cursor.clone(),
                            }),
                        )
                        .aria_label("Load more Sessions")
                    } else {
                        gpui_view::disabled_button(
                            "more-sessions".into(),
                            more,
                            "Load more Sessions".into(),
                        )
                    });
                }
            }
            None => {
                let message = match &state.sessions {
                    Read::Failed(_) => {
                        "Couldn't read your Sessions. Check the connection, then refresh."
                    }
                    Read::Loading | Read::Unavailable if connected || reconnecting => {
                        "Gathering your Sessions…"
                    }
                    _ => "Sessions unavailable.",
                };
                let loading = matches!(state.sessions, Read::Loading | Read::Unavailable)
                    && (connected || reconnecting);
                list = list.child(
                    div()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(message)
                        .when(loading, |list| {
                            list.children([(0, 180.), (1, 132.)].map(|(index, width)| {
                                super::motion::shimmer(
                                    gpui::ElementId::Name(
                                        format!("sessions-skeleton-{index}").into(),
                                    ),
                                    px(width),
                                    palette,
                                )
                            }))
                        }),
                );
            }
        }
        column()
            .min_h_0()
            .flex_1()
            .child(
                div().px_4().pb_3().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(32.))
                        .px_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(palette.field_edge))
                        .bg(rgb(palette.recess))
                        .child(icon(Icon::Search, 14., palette.secondary_ink))
                        .child(div().flex_1().min_w_0().child(search)),
                ),
            )
            .when(!compact, |body| body.child(filters))
            .child(list)
    }

    pub(super) fn switcher_sheet(
        &mut self,
        state: &State,
        palette: ShellPalette,
        dark: bool,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let connected = state.connection.revision().is_some();
        let tx = self.sender.clone();
        let new_chat = if connected {
            text_action(
                gpui_view::action_button_with_body(
                    "new-chat".into(),
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon(Icon::Plus, 16., palette.current_ink))
                        .child("New chat")
                        .child(mono().text_size(px(11.)).opacity(0.8).child("⌘N")),
                    "New chat".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Intent(Intent::NewChat));
                    }),
                ),
                palette,
            )
            .font_weight(FontWeight::BOLD)
        } else {
            gpui_view::disabled_button("new-chat".into(), "New chat", "New chat".into())
        }
        .h(px(36.))
        .px_3()
        .rounded(px(6.))
        .flex()
        .items_center()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .focus_visible(move |style| style.shadow(glow(palette)));
        let theme = if dark { "light" } else { "dark" };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(48.))
            .px_4()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("YCoding"),
            )
            .child(new_chat)
            .child(div().flex_1())
            .child(self.icon_button(
                "switcher-theme",
                if dark {
                    "Use the light theme"
                } else {
                    "Use the dark theme"
                },
                if dark { Icon::Sun } else { Icon::Moon },
                palette,
                Action::Presentation(PresentationChange::Theme(theme)),
            ))
            .child(self.icon_button(
                "switcher-close",
                "Close sessions",
                Icon::Close,
                palette,
                Action::CloseSwitcher,
            ));
        let directory = self.session_directory(state, palette, animate, window, cx, false);
        let tools = div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .child(self.switcher_link(
                "dots-access",
                "Dots access",
                palette,
                Action::System(management::Tab::Dots),
                connected,
            ))
            .child(if connected {
                self.icon_button(
                    "refresh",
                    "Refresh",
                    Icon::Refresh,
                    palette,
                    Action::Intent(Intent::Refresh),
                )
                .size(px(28.))
                .into_any_element()
            } else {
                gpui_view::disabled_button("refresh".into(), "", "Refresh".into())
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .p_0()
                    .child(icon(Icon::Refresh, 16., palette.tertiary_ink))
                    .into_any_element()
            });
        let waiting = self.waiting_sessions(state);
        let dot_threads = view::displayable(&state.dot_threads, &state.connection)
            .is_some_and(|threads| !threads.is_empty());
        let mut destinations = vec![
            (Page::Chat, "Chat", Icon::Chat, waiting),
            (Page::Sessions, "Sessions", Icon::Lines, waiting),
            (Page::Projects, "Projects", Icon::People, 0),
            (Page::Team, "Team", Icon::People, 0),
            (Page::Workspaces, "Workspaces", Icon::Folder, 0),
            (Page::Usage, "Usage", Icon::Gauge, 0),
            (Page::Settings, "Settings", Icon::Sliders, 0),
        ];
        if dot_threads {
            destinations.insert(2, (Page::DotThreads, "Dot threads", Icon::Chat, 0));
        }
        let mut nav = div()
            .id("navigation")
            .scene_probe("navigation")
            .role(Role::Group)
            .aria_label("Navigation")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .px_3()
            .pt_2()
            .pb_3()
            .border_t_1()
            .border_color(rgb(palette.divider));
        for (page, label, glyph, badge) in destinations {
            let current = state.page == page;
            let tx = self.sender.clone();
            let ink = if current {
                palette.current_ink
            } else {
                palette.ink
            };
            nav = nav.child(
                gpui_view::action_button_with_body(
                    format!("navigation-{label}"),
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .child(icon(
                            glyph,
                            16.,
                            if current {
                                palette.current_ink
                            } else {
                                palette.secondary_ink
                            },
                        ))
                        .child(div().flex_1().child(label))
                        .when(badge > 0, |row| {
                            row.child(
                                mono()
                                    .text_color(rgb(palette.warning_ink))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(badge.to_string()),
                            )
                        }),
                    label.into(),
                    Some(current),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Intent(Intent::Show(page)));
                    }),
                )
                .debug_selector(|| format!("activity-destination-{label}"))
                .h(px(32.))
                .px_3()
                .py_0()
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(ink))
                .when(current, |row| row.bg(rgb(palette.current)))
                .when(!current, |row| {
                    row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
                })
                .focus_visible(move |style| style.shadow(glow(palette))),
            );
        }
        let sheet = div()
            .id("session-switcher")
            .scene_probe("session-switcher")
            .role(Role::Dialog)
            .aria_label("Sessions and navigation")
            .absolute()
            .top_0()
            .left_0()
            .bottom_0()
            .w(px(SWITCHER_WIDTH))
            .flex()
            .flex_col()
            .occlude()
            .bg(rgb(palette.chrome))
            .border_r_1()
            .border_color(rgb(palette.divider))
            .shadow(lifted(palette))
            .child(header)
            .child(directory)
            .child(tools)
            .child(nav);
        let sheet = if animate {
            sheet
                .with_animation(
                    "session-switcher-in",
                    Animation::new(motion::QUICK).with_easing(ease_out_quint()),
                    move |element, delta| {
                        element
                            .left(px(-motion::TRAVEL * (1. - delta)))
                            .opacity(delta)
                    },
                )
                .into_any_element()
        } else {
            sheet.into_any_element()
        };
        let tx = self.sender.clone();
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("switcher-scrim")
                    .absolute()
                    .inset_0()
                    .bg(alpha(palette.terminal, 0.55))
                    .on_click(move |_, _, cx| {
                        let _ = tx.try_send(Action::CloseSwitcher);
                        cx.stop_propagation();
                    }),
            )
            .child(sheet)
            .into_any_element()
    }

    fn switcher_link(
        &self,
        id: &str,
        label: &str,
        palette: ShellPalette,
        action: Action,
        enabled: bool,
    ) -> AnyElement {
        if enabled {
            self.button(id, label, None, action)
                .px_0()
                .text_size(px(tokens::LABEL.size))
                .text_color(rgb(palette.secondary_ink))
                .hover(move |style| style.text_color(rgb(palette.ink)))
                .into_any_element()
        } else {
            gpui_view::disabled_button(id.into(), label, label.into())
                .px_0()
                .text_size(px(12.))
                .into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn switcher_row(
        &self,
        state: &State,
        row: &ui::SessionRow,
        label: String,
        actionable: Option<u64>,
        palette: ShellPalette,
        animate: bool,
        compact: bool,
    ) -> Div {
        let selected = state
            .chat
            .session
            .as_ref()
            .is_some_and(|session| session.id == row.id);
        let status = view::session_status(row);
        let tone = row_tone(row);
        let ink = match tone {
            Tone::Waiting => palette.warning_ink,
            Tone::Running => palette.current_ink,
            _ => palette.tertiary_ink,
        };
        let glyph = match tone {
            Tone::Waiting => icon(Icon::Hand, 14., palette.warning_graphic).into_any_element(),
            _ => status_dot(
                tone,
                palette,
                animate && actionable.is_some() && row.status_known,
                &row.id,
            ),
        };
        let title = view::safe_text(&row.title);
        let group = SharedString::from(format!("switcher-row-{}", row.id));
        let open = match actionable {
            Some(revision) => {
                let tx = self.sender.clone();
                let session_id = row.id.clone();
                gpui_view::action_button_with_body(
                    format!("session-{}", row.id),
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .min_w_0()
                        .child(glyph)
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .when(row.origin.as_deref() == Some("dots-executor"), |line| {
                            line.child(
                                state_label("Dots", Tone::Idle, palette)
                                    .scene_probe(&format!("dots-origin-{}", row.id)),
                            )
                        })
                        .when(!compact, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_size(px(tokens::LABEL.size))
                                    .text_color(rgb(ink))
                                    .child(status),
                            )
                        }),
                    label,
                    Some(selected),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Intent(Intent::SelectSession {
                            revision,
                            session_id: session_id.clone(),
                        }));
                    }),
                )
            }
            None => gpui_view::disabled_button(format!("session-{}", row.id), &title, label),
        }
        .flex_1()
        .min_w_0()
        .h(px(36.))
        .px_2()
        .py_0()
        .flex()
        .items_center()
        .text_size(px(14.))
        .font_weight(FontWeight::NORMAL)
        .focus_visible(move |style| style.shadow(glow(palette)));
        let pin_label = view::safe_text(&view::pin_label(row));
        let pin_ink = if row.pinned {
            palette.accent_graphic
        } else {
            palette.secondary_ink
        };
        let pin = match actionable {
            Some(revision) => {
                let tx = self.sender.clone();
                let intent = view::pin_intent(revision, row);
                gpui_view::action_button_with_body(
                    format!("pin-{}", row.id),
                    icon(Icon::Pin, 14., pin_ink),
                    pin_label.clone(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Intent(intent.clone()));
                    }),
                )
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            }
            None => gpui_view::disabled_button(format!("pin-{}", row.id), "", pin_label.clone())
                .child(icon(Icon::Pin, 14., palette.tertiary_ink)),
        }
        .tooltip(super::icons::hint(&pin_label, palette))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .p_0()
        .rounded(px(6.))
        .opacity(if selected || row.pinned { 1. } else { 0. })
        .group_hover(group.clone(), |style| style.opacity(1.))
        .focus_visible(|style| style.opacity(1.));
        div()
            .group(group)
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .rounded(px(6.))
            .scene_probe(&format!("session-list-row-{}", row.id))
            .when(selected, |line| {
                line.bg(rgb(palette.current)).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(2.))
                        .rounded_full()
                        .bg(rgb(palette.accent_graphic)),
                )
            })
            .when(!selected, |line| {
                line.hover(move |style| crate::gpui_host::shell::raise(style, palette))
            })
            .child(open)
            .when(!compact, |row| row.child(pin))
    }

    pub(super) fn landing(
        &mut self,
        state: &State,
        palette: ShellPalette,
        focused: bool,
        animate: bool,
        width: f32,
        anchor: &CompletionAnchor,
    ) -> AnyElement {
        let connected = state.connection.revision().is_some();
        let read = view::displayable(&state.chat.directories, &state.connection);
        let directories = read.map_or(&[][..], Vec::as_slice);
        let selected = self.draft.directory.as_deref().map(|path| {
            directories
                .iter()
                .find(|dir| dir.path == path)
                .map_or_else(|| basename(path), |dir| view::safe_text(&dir.name))
        });
        let picker = {
            let tx = self.sender.clone();
            gpui_view::action_button_with_body(
                "landing-workspace".into(),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.ink))
                            .child(
                                selected
                                    .clone()
                                    .unwrap_or_else(|| "Choose repository".into()),
                            ),
                    )
                    .when(selected.is_none(), |line| {
                        line.child(div().text_color(rgb(palette.tertiary_ink)).child("/"))
                            .child(
                                div()
                                    .text_color(rgb(palette.current_ink))
                                    .child("server default"),
                            )
                    })
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("▾"),
                    ),
                "Choose the workspace for this chat".into(),
                Some(self.picker_open),
                Rc::new(move || {
                    let _ = tx.try_send(Action::Picker);
                }),
            )
            .aria_expanded(self.picker_open)
            .min_w_0()
            .max_w(px(360.))
            .h(px(28.))
            .px_2()
            .py_0()
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            .focus_visible(move |style| style.shadow(glow(palette)))
        };
        let mut options = div()
            .id("landing-workspace-options")
            .role(Role::Group)
            .aria_label("Workspaces")
            .flex()
            .flex_col()
            .gap(px(2.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.sheet))
            .shadow(raised(palette));
        for dir in directories {
            let current = self.draft.directory.as_deref() == Some(dir.path.as_str());
            let tx = self.sender.clone();
            let path = dir.path.clone();
            options = options.child(
                gpui_view::action_button_with_body(
                    format!("landing-directory-{}", dir.path),
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(view::safe_text(&dir.name)),
                        )
                        .child(
                            mono()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(view::safe_text(&dir.path)),
                        ),
                    view::safe_text(&dir.name),
                    Some(current),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Directory(Some(path.clone())));
                        let _ = tx.try_send(Action::Picker);
                    }),
                )
                .px_3()
                .h(px(32.))
                .py_0()
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(13.))
                .when(current, |row| row.bg(rgb(palette.current)))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
            );
        }
        let tx = self.sender.clone();
        options = options
            .child(
                gpui_view::action_button_with_body(
                    "landing-choose-folder".into(),
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon(Icon::Plus, 14., palette.secondary_ink))
                        .child("Choose folder…"),
                    "Choose a folder".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Picker);
                        let _ = tx.try_send(Action::ChooseFolder);
                    }),
                )
                .px_3()
                .h(px(32.))
                .py_0()
                .flex()
                .items_center()
                .text_size(px(13.))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
            )
            .child({
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    "landing-manage-folders".into(),
                    div().child("Manage folders…"),
                    "Manage workspace folders".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Picker);
                        let _ = tx.try_send(Action::Pane(Pane::Workspaces));
                    }),
                )
                .px_3()
                .h(px(32.))
                .py_0()
                .flex()
                .items_center()
                .text_size(px(13.))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            });
        let refresh = self
            .icon_button(
                "landing-refresh",
                "Refresh workspaces",
                Icon::Refresh,
                palette,
                Action::Intent(Intent::Refresh),
            )
            .size(px(28.));
        let hint = match &selected {
            Some(name) => format!("Sending to {name}. Your draft stays here."),
            None => {
                "No workspace chosen: this chat uses the server default. Your draft stays here."
                    .to_owned()
            }
        };
        let hero_width = (width - 48.).clamp(320., 768.);
        let compact = hero_width < 560.;
        let columns = if compact { 2. } else { 4. };
        let card_width = ((hero_width - 10. * (columns - 1.)) / columns).floor();
        let cards_row = STARTERS
            .iter()
            .enumerate()
            .map(|(index, (text, title, detail))| {
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    format!("landing-suggestion-{index}"),
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_1()
                        .size_full()
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(icon(
                                    [Icon::Lines, Icon::Refresh, Icon::Search, Icon::Folder][index],
                                    14.,
                                    palette.current_ink,
                                ))
                                .child(
                                    div()
                                        .text_size(px(tokens::LABEL.size))
                                        .text_color(rgb(palette.tertiary_ink))
                                        .child(format!("0{}", index + 1)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.ink))
                                .child(*title),
                        )
                        .child(
                            div()
                                .text_size(px(tokens::LABEL.size))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(*detail),
                        ),
                    format!("Use the draft: {text}"),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Prefill(text));
                    }),
                )
                .w(px(card_width))
                .h(px(90.))
                .px(px(14.))
                .py_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(sheen(palette))
                .shadow(paper_shadow(palette))
                .hover(move |style| {
                    let mut layers = hovered(palette);
                    layers.extend(accent_glow(palette, 0.22));
                    style
                        .border_color(rgb(palette.accent_graphic))
                        .shadow(layers)
                        .bg(rgb(palette.hover))
                })
                .focus_visible(move |style| style.shadow(glow(palette)))
            });
        let starters = div()
            .id("landing-starters")
            .role(Role::Group)
            .aria_label("Starting points")
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .on_key_down(roving)
            .children(cards_row.enumerate().map(|(index, card)| {
                super::motion::enter_nth(card, format!("landing-starter-in-{index}"), index)
            }));
        let recent = view::displayable_at(&state.sessions, &state.connection)
            .map(|(page, revision)| {
                let mut rows = page
                    .items
                    .iter()
                    .filter(|row| row.ordinary && !row.archived)
                    .collect::<Vec<_>>();
                rows.sort_by_key(|row| (std::cmp::Reverse(row.activity), row.id.clone()));
                rows.truncate(8);
                (rows, revision)
            })
            .unwrap_or_default();
        let (rows, revision) = recent;
        let now = now_ms();
        let empty = rows.is_empty();
        let shelf_rows = rows.into_iter().take(RECENT).map(|row| {
            let title = view::safe_text(&row.title);
            let place = row.directory.as_deref().map(basename).unwrap_or_default();
            let tone = row_tone(row);
            let meta = [Some(place), relative_time(now, row.activity)]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let line = div()
                .flex()
                .items_center()
                .gap_3()
                .h(px(44.))
                .px_3()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .text_color(rgb(palette.ink))
                        .child(title.clone()),
                )
                .when(!matches!(tone, Tone::Idle), |line| {
                    line.child(state_label(view::session_status(row), tone, palette))
                })
                .child(
                    div()
                        .flex_none()
                        .text_size(px(tokens::LABEL.size))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(meta),
                );
            match revision {
                Some(revision) => {
                    let tx = self.sender.clone();
                    let session_id = row.id.clone();
                    let open = move || {
                        let _ = tx.try_send(Action::Intent(Intent::SelectSession {
                            revision,
                            session_id: session_id.clone(),
                        }));
                    };
                    let key = open.clone();
                    line.id(format!("landing-recent-{}", row.id))
                        .role(Role::Button)
                        .aria_label(format!("Open Session {title}"))
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
                        .focus_visible(move |style| style.shadow(glow(palette)))
                        .on_key_down(move |event, _, cx| {
                            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                                key();
                                cx.stop_propagation();
                            }
                        })
                        .on_click(move |_, _, cx| {
                            open();
                            cx.stop_propagation();
                        })
                        .into_any_element()
                }
                None => line.opacity(0.6).into_any_element(),
            }
        });
        let shelf = if empty {
            div()
                .px_3()
                .py_3()
                .text_size(px(13.))
                .text_color(rgb(palette.tertiary_ink))
                .child("Your recent Sessions gather here once you start one.")
                .into_any_element()
        } else {
            div()
                .id("landing-recent")
                .scene_probe("landing-recent")
                .role(Role::Group)
                .aria_label("Recent Sessions")
                .rounded(px(8.))
                .bg(rgb(palette.chrome))
                .border_1()
                .border_color(rgb(palette.divider))
                .flex()
                .flex_col()
                .on_key_down(roving)
                .children(shelf_rows)
                .into_any_element()
        };
        let count = read.map(Vec::len);
        let workspace = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .child(if connected {
                picker.into_any_element()
            } else {
                gpui_view::disabled_button(
                    "landing-workspace".into(),
                    "Connect to choose a repository",
                    "Choose the workspace for this chat".into(),
                )
                .into_any_element()
            })
            .child(refresh)
            .when_some(count, |row, count| {
                row.child(
                    div()
                        .id("landing-repository-count")
                        .scene_probe("landing-repository-count")
                        .text_size(px(tokens::LABEL.size))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(format!(
                            "{count} {}",
                            if count == 1 {
                                "repository"
                            } else {
                                "repositories"
                            }
                        )),
                )
            });
        let heading = div().flex().justify_center().child(
            div()
                .id("landing-brand")
                .scene_probe("landing-brand")
                .flex()
                .items_center()
                .gap_3()
                .font_family("Geist Pixel")
                .text_size(px(28.))
                .line_height(px(34.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .child(brand_mark(30., palette))
                .child(WORDMARK),
        );
        let hero = column()
            .id("landing")
            .scene_probe("landing")
            .relative()
            .w(px(hero_width))
            .gap_5()
            .py_6()
            .child(heading)
            .child(workspace)
            .when(self.picker_open && connected, |hero| hero.child(options))
            .child(
                column()
                    .gap_2()
                    .child(self.composer(palette, focused, anchor))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("{} {hint}", greeting(local_hour()))),
                    ),
            )
            .child(starters)
            .child(
                column()
                    .gap_1()
                    .child(
                        div()
                            .px_3()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child("RECENT SESSIONS"),
                    )
                    .child(shelf),
            );
        let living = div()
            .scene_probe("living-canvas")
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .left_0()
            .child(atelier::living::element(
                palette,
                landing_motion(state, animate),
                if focused { 0.06 } else { 0.1 },
            ));
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(living)
            .child(
                div()
                    .id("landing-scroll")
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_h_full()
                            .items_center()
                            .justify_center()
                            .child(hero),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.focus_handle(cx).contains_focused(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{atelier::View, presentation::shell_palette};

    #[test]
    fn the_greeting_follows_the_hour_of_the_local_day() {
        for (hour, expected) in [
            (4, "Good evening."),
            (5, "Good morning."),
            (11, "Good morning."),
            (12, "Good afternoon."),
            (17, "Good afternoon."),
            (18, "Good evening."),
            (23, "Good evening."),
            (0, "Good evening."),
        ] {
            assert_eq!(greeting(hour), expected, "hour {hour}");
        }
    }

    #[test]
    fn relative_times_appear_only_for_reported_epoch_times_not_in_the_future() {
        let now = 1_765_526_400_000;
        assert_eq!(
            relative_time(now, now - 10_000).as_deref(),
            Some("just now")
        );
        assert_eq!(
            relative_time(now, now - 14 * 60_000).as_deref(),
            Some("14 min ago")
        );
        assert_eq!(
            relative_time(now, now - 3 * 3_600_000).as_deref(),
            Some("3 h ago")
        );
        assert_eq!(
            relative_time(now, now - 4 * 86_400_000).as_deref(),
            Some("4 d ago")
        );
        assert_eq!(relative_time(now, 9), None, "an ordinal is not a time");
        assert_eq!(relative_time(now, now + 1), None);
    }

    #[test]
    fn the_view_nav_is_the_preview_segmented_control_at_the_reference_size() {
        let nav = nav_metrics(1440.);
        assert_eq!(nav.widths, [107.; 3]);
        assert_eq!((nav.text, nav.icons, nav.tab), (14., true, 32.));
        assert_eq!(nav.size(), (335., 42.), "333 by 40 inside its 1pt border");
        assert_eq!(nav.starts(), [0., 109., 218.]);
    }

    #[test]
    fn the_view_nav_narrows_in_two_steps_and_drops_icons_last() {
        assert_eq!(nav_metrics(1100.).widths, [107.; 3]);
        let medium = nav_metrics(1099.9);
        assert_eq!(medium.widths, [87.; 3]);
        assert_eq!((medium.text, medium.icons, medium.tab), (13., true, 32.));
        assert_eq!(medium.size(), (275., 42.));
        assert_eq!(nav_metrics(590.1).widths, [87.; 3]);
        let compact = nav_metrics(590.);
        assert_eq!(
            (compact.text, compact.icons, compact.tab),
            (13., false, 30.)
        );
        assert_eq!(compact.size().1, 40.);
        assert!(compact.size().0 < medium.size().0);
        assert_eq!(nav_metrics(f32::NAN).widths, compact.widths);
    }

    #[test]
    fn the_filled_tab_sits_under_the_selected_button_and_glides_between_them() {
        let nav = nav_metrics(1440.);
        assert_eq!(nav.place(0.), (5., 107.));
        assert_eq!(nav.place(1.), (114., 107.));
        assert_eq!(nav.place(2.), (223., 107.));
        assert_eq!(nav.place(0.5), (59.5, 107.));
        let compact = nav_metrics(500.);
        let (left, width) = compact.place(1.5);
        assert_eq!(left, 5. + (compact.starts()[1] + compact.starts()[2]) / 2.);
        assert_eq!(width, (compact.widths[1] + compact.widths[2]) / 2.);
    }

    #[test]
    fn the_tab_indicator_moves_in_380_ms_and_resizes_in_280_ms_like_the_preview() {
        assert_eq!(tokens::TAB_GLIDE_MS, 380);
        assert_eq!(TAB_WIDTH_MS, 280);
    }

    #[test]
    fn tab_keys_move_between_views_and_stop_at_the_ends() {
        let last = View::ALL.len() - 1;
        assert_eq!(tab_target("left", 0, last), Some(0));
        assert_eq!(tab_target("right", 0, last), Some(1));
        assert_eq!(tab_target("right", last, last), Some(last));
        assert_eq!(tab_target("home", last, last), Some(0));
        assert_eq!(tab_target("end", 0, last), Some(last));
        assert_eq!(tab_target("a", 1, last), None);
    }

    #[test]
    fn only_running_rows_breathe_and_only_with_animation() {
        let palette = shell_palette("dark", true);
        for (tone, animate, expected) in [
            (Tone::Running, true, 1),
            (Tone::Running, false, 0),
            (Tone::Waiting, true, 0),
            (Tone::Idle, true, 0),
        ] {
            motion::begin_frame();
            status_dot(tone, palette, animate, "ses_a");
            assert_eq!(motion::running(), expected);
        }
    }

    #[test]
    fn signal_landing_requires_confirmed_current_work_and_motion() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "fixture".into(),
            pid: 1,
        };
        for (revision, status_known, running, waiting, expected) in [
            (3, true, true, false, 1),
            (3, true, true, true, 0),
            (3, true, false, false, 0),
            (3, false, true, false, 0),
            (2, true, true, false, 0),
        ] {
            state.sessions = ui::Read::Ready(ui::AtRevision {
                revision,
                value: ui::SessionPage {
                    items: vec![ui::SessionRow {
                        id: "ses_board".into(),
                        title: "Sort files".into(),
                        directory: None,
                        parent_id: None,
                        origin: None,
                        activity: 1,
                        archived: false,
                        pinned: false,
                        ordinary: true,
                        status_known,
                        running,
                        waiting,
                    }],
                    next: None,
                },
            });
            for animate in [true, false] {
                motion::begin_frame();
                atelier::living::element(
                    shell_palette("dark", true),
                    landing_motion(&state, animate),
                    1.,
                );
                assert_eq!(motion::running(), if animate { expected } else { 0 });
            }
        }
    }

    #[test]
    fn signal_paper_keeps_the_reflection_tight_and_lightens_daylight_shadows() {
        let dark = paper_shadow(shell_palette("dark", true));
        let light = paper_shadow(shell_palette("light", false));
        for layers in [&dark, &light] {
            assert_eq!(layers.len(), 3);
            assert_eq!(layers[0].offset.y, px(1.));
            assert_eq!(layers[1].offset.y, px(6.));
            assert_eq!(layers[1].blur_radius, px(20.));
            assert!(layers[2].inset);
            assert_eq!(layers[2].offset.y, px(1.));
        }
        assert!(light[0].color.a < dark[0].color.a);
        assert!(light[1].color.a < dark[1].color.a);
    }

    #[test]
    fn idle_frames_request_no_animation() {
        motion::begin_frame();
        for tone in [Tone::Waiting, Tone::Idle] {
            status_dot(tone, shell_palette("light", false), true, "ses_b");
        }
        assert_eq!(motion::running(), 0);
    }
}

#[cfg(test)]
mod gate_glow_tests {
    use super::*;

    fn palette() -> ShellPalette {
        crate::presentation::shell_palette("dark", true)
    }

    #[test]
    fn the_glow_is_layered_with_decreasing_alpha_and_strengthens_with_the_breath() {
        let calm = gate_glow(0xff876b, 0.);
        let peak = gate_glow(0xff876b, 1.);
        assert_eq!(calm.len(), 3);
        assert!(
            peak.windows(2)
                .all(|pair| pair[0].color.a > pair[1].color.a)
        );
        assert!(
            peak.iter()
                .zip(&calm)
                .all(|(peak, calm)| peak.color.a > calm.color.a)
        );
        assert!(
            peak.windows(2)
                .all(|pair| pair[0].blur_radius < pair[1].blur_radius)
        );
    }

    #[test]
    fn the_edge_rests_on_the_attention_graphic_and_reaches_the_stronger_attention_step_at_the_peak()
    {
        let palette = palette();
        assert_eq!(gate_edge(palette, 0.), palette.warning_graphic);
        assert_eq!(gate_edge(palette, 1.), palette.warning_solid_hover);
        assert_ne!(gate_edge(palette, 0.5), gate_edge(palette, 0.));
    }
}

#[cfg(test)]
mod brand_tests {
    use super::*;

    #[test]
    fn the_chrome_mark_is_the_canonical_branch_y_geometry() {
        let canonical = include_str!("../../../../assets/brand/ycoding-wordmark.svg");
        for path in [
            r##"<path d="M40 40h40l48 64-24 32z" fill="#67D7A4"/>"##,
            r##"<path d="M176 40h40l-64 96-24-32z" fill="#F2F3F5"/>"##,
            r##"<path d="M104 112h48v104h-48z" fill="#F2F3F5"/>"##,
            r##"<rect x="116" y="104" width="24" height="24" transform="rotate(45 128 116)" fill="#F0BE62"/>"##,
            ">YCoding</text>",
        ] {
            assert!(
                canonical.contains(path),
                "the canonical wordmark still draws {path}"
            );
        }
        assert_eq!(
            BRAND_ARMS,
            [
                [(40., 40.), (80., 40.), (128., 104.), (104., 136.)],
                [(176., 40.), (216., 40.), (152., 136.), (128., 104.)],
                [(104., 112.), (152., 112.), (152., 216.), (104., 216.)],
            ]
        );
        assert_eq!(WORDMARK, "YCoding");
    }
}
