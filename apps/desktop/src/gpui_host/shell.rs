use gpui::{
    Animation, BoxShadow, ElementId, FontWeight, Hsla, SharedString, Stateful, ease_out_quint,
    point,
};

use super::{
    icons::{Icon, icon},
    *,
};
pub(in crate::gpui_host) mod quick_panel;
use crate::{
    presentation::{ShellPalette, tokens},
    view::PageLabel,
};

const NAV_GAP: f32 = 0.;
const NAV_PAD: f32 = 4.;
const NAV_BORDER: f32 = 1.;
const TAB_WIDTH_MS: u64 = 280;
const SWITCHER_WIDTH: f32 = 380.;

#[derive(Default)]
pub(super) struct RailScroll {
    search: String,
    filters: [RailPosition; RailFilter::ALL.len()],
}

#[derive(Default)]
struct RailPosition {
    handle: ScrollHandle,
    rows: Vec<Option<String>>,
}

impl RailScroll {
    pub(super) fn follow_search(&mut self, search: &str) {
        if self.search != search {
            search.clone_into(&mut self.search);
            self.filters = Default::default();
        }
    }

    fn track(
        &mut self,
        list: Stateful<Div>,
        rows: Vec<Option<String>>,
        search: &str,
        filter: RailFilter,
    ) -> Stateful<Div> {
        self.follow_search(search);
        let position = &mut self.filters[filter as usize];
        let scroll = position.handle.clone();
        let list = list.track_scroll(&scroll);
        if position.rows == rows {
            return list;
        }
        let prior = std::mem::replace(&mut position.rows, rows);
        let offset = scroll.offset();
        if offset.y >= px(0.) {
            return list;
        }
        let anchor = prior
            .iter()
            .enumerate()
            .skip(scroll.top_item())
            .find_map(|(index, id)| {
                let id = id.as_ref()?;
                let bounds = scroll.bounds_for_item(index)?;
                let y = bounds.top() + offset.y - scroll.bounds().top();
                if y >= scroll.bounds().size.height || y + bounds.size.height <= px(0.) {
                    return None;
                }
                let next = position
                    .rows
                    .iter()
                    .position(|item| item.as_ref() == Some(id))?;
                Some((next, y))
            });
        list.when_some(anchor, |list, (next, y)| {
            list.child(
                gpui::canvas(
                    move |_, window, cx| {
                        if let Some(bounds) = scroll.bounds_for_item(next) {
                            let target = (scroll.bounds().top() + y - bounds.top())
                                .clamp(-scroll.max_offset().y, px(0.));
                            if (target - scroll.offset().y).abs() > px(0.5) {
                                scroll.set_offset(point(offset.x, target));
                                let view = window.current_view();
                                cx.defer(move |cx| cx.notify(view));
                            }
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
    }
}

pub(super) const STARTERS: [(&str, &str, &str); 4] = [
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

pub(super) fn local_hour() -> u32 {
    #[cfg(feature = "visual-fixture")]
    if let Some((hour, _)) = FIXED_CLOCK.get() {
        return hour;
    }
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut local) };
    local.tm_hour as u32
}

pub(crate) fn now_ms() -> u64 {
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
    div().font_family(crate::fonts::MONO_FAMILY)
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

/// The canonical pixel Y of `assets/brand/ycoding-mark.svg` in its 256 viewBox.
const BRAND_PIXELS: [(f32, f32, f32, f32); 7] = [
    (40., 40., 32., 64.),
    (184., 40., 32., 64.),
    (40., 112., 32., 32.),
    (72., 112., 32., 64.),
    (152., 112., 32., 64.),
    (184., 112., 32., 32.),
    (112., 184., 32., 32.),
];
const WORDMARK: &str = "YCoding";

const BRAND_VIEWBOX: f32 = 256.;

pub(super) fn brand_pixel_rect(
    size: f32,
    (x, y, w, h): (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    let scale = size / BRAND_VIEWBOX;
    (x * scale, y * scale, w * scale, h * scale)
}

/// The brand mark at `size` points: the pixel Y from `assets/brand/ycoding-mark.svg` in
/// `accent-graphic`, keeping its canonical 256 viewBox padding and light/dark contrast.
pub(crate) fn brand_mark(size: f32, palette: ShellPalette) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let side = f32::from(bounds.size.width.min(bounds.size.height));
            for &pixel in &BRAND_PIXELS {
                let (x, y, w, h) = brand_pixel_rect(side, pixel);
                let origin = bounds.origin + point(px(x), px(y));
                window.paint_quad(gpui::fill(
                    Bounds::new(origin, gpui::size(px(w), px(h))),
                    rgb(palette.accent_graphic),
                ));
            }
        },
    )
    .flex_none()
    .size(px(size))
}

/// The brand mark and the `YCoding` wordmark.
pub(super) fn wordmark(palette: ShellPalette) -> Stateful<Div> {
    brand_lockup(palette, 28.)
        .text_size(px(18.))
        .line_height(px(22.))
        .child(div().flex_none().whitespace_nowrap().child(WORDMARK))
}

pub(super) fn wordmark_for(palette: ShellPalette, width: f32) -> Stateful<Div> {
    if width >= 1100. {
        brand_lockup(palette, 35.)
            .text_size(px(20.))
            .line_height(px(24.))
            .child(div().flex_none().whitespace_nowrap().child(WORDMARK))
    } else {
        wordmark(palette)
    }
}

fn brand_lockup(palette: ShellPalette, mark_size: f32) -> Stateful<Div> {
    div()
        .id("wordmark")
        .scene_probe("wordmark")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .text_size(px(18.))
        .font_family(crate::fonts::PIXEL_FAMILY)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .aria_label(WORDMARK)
        .child(brand_mark(mark_size, palette))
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
    tab: f32,
}

fn nav_metrics(width: f32) -> NavMetrics {
    if width >= 900. {
        NavMetrics {
            widths: [110., 109., 110.],
            text: 15.,
            tab: 32.,
        }
    } else if width > 590. {
        NavMetrics {
            widths: [87.; 3],
            text: 13.,
            tab: 32.,
        }
    } else {
        NavMetrics {
            widths: [64., 64., 84.],
            text: 13.,
            tab: 26.,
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

pub(super) fn tab_target(key: &str, focused: usize, last: usize) -> Option<usize> {
    match key {
        "left" => Some(focused.saturating_sub(1)),
        "right" => Some((focused + 1).min(last)),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OpsNavTarget {
    Projects,
    Team,
    Subagents,
    Shells,
    Context,
    Usage,
}

impl OpsNavTarget {
    pub(super) const ALL: [Self; 6] = [
        Self::Projects,
        Self::Team,
        Self::Subagents,
        Self::Shells,
        Self::Context,
        Self::Usage,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Team => "Team",
            Self::Subagents => "Subagents",
            Self::Shells => "Shells",
            Self::Context => "Context",
            Self::Usage => "Usage",
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Projects => "ops-nav-projects",
            Self::Team => "ops-nav-team",
            Self::Subagents => "ops-nav-subagents",
            Self::Shells => "ops-nav-shells",
            Self::Context => "ops-nav-context",
            Self::Usage => "ops-nav-usage",
        }
    }

    pub(super) fn screen_id(self) -> usize {
        match self {
            Self::Projects => 7,
            Self::Team => 8,
            Self::Subagents => 9,
            Self::Shells => 10,
            Self::Context => 14,
            Self::Usage => 16,
        }
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Self::Projects => Icon::Folder,
            Self::Team => Icon::People,
            Self::Subagents => Icon::Bot,
            Self::Shells => Icon::Terminal,
            Self::Context => Icon::PieChart,
            Self::Usage => Icon::Chart,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct OpsNavCounts {
    pub subagents: Option<u64>,
    pub shells: Option<usize>,
    pub partial_shells: bool,
    pub context_percent: Option<u64>,
}

pub(super) fn ops_nav_counts_from_facts(facts: &super::footer::Facts<'_>) -> OpsNavCounts {
    OpsNavCounts {
        subagents: facts.subagents,
        shells: facts.shells,
        partial_shells: facts.partial_shells,
        context_percent: facts.context,
    }
}

pub(super) fn ops_nav_active(
    page: Page,
    team_ops_route: Option<screen_index::TeamOpsRoute>,
    companion_open: bool,
    companion_tab: crate::companion::Tab,
    usage_open: bool,
) -> Option<OpsNavTarget> {
    match page {
        Page::Projects => Some(OpsNavTarget::Projects),
        Page::Team => match team_ops_route {
            Some(
                screen_index::TeamOpsRoute::Subagents | screen_index::TeamOpsRoute::AgentDetail,
            ) => Some(OpsNavTarget::Subagents),
            Some(screen_index::TeamOpsRoute::Shells | screen_index::TeamOpsRoute::ShellOutput) => {
                Some(OpsNavTarget::Shells)
            }
            _ => Some(OpsNavTarget::Team),
        },
        Page::Usage => Some(OpsNavTarget::Usage),
        Page::Chat if companion_open && usage_open => Some(OpsNavTarget::Usage),
        Page::Chat if companion_open && companion_tab == crate::companion::Tab::Context => {
            Some(OpsNavTarget::Context)
        }
        _ => None,
    }
}

pub(super) fn ops_nav_height(width: f32) -> f32 {
    if width <= 640. { 80. } else { 51. }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HeaderGlyph {
    AudioLines,
    MousePointer2,
    AudioWaveform,
    Settings2,
    Ellipsis,
}

pub(super) fn header_glyph(glyph: HeaderGlyph, dimension: f32, color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let scale = dimension / 24.;
            let p = |x: f32, y: f32| origin + point(px(x * scale), px(y * scale));
            let radii = |r: f32| point(px(r * scale), px(r * scale));
            let circle = |path: &mut gpui::PathBuilder, cx: f32, cy: f32, r: f32| {
                path.move_to(p(cx + r, cy));
                path.arc_to(radii(r), px(0.), true, true, p(cx - r, cy));
                path.arc_to(radii(r), px(0.), true, true, p(cx + r, cy));
            };
            let mut path = if matches!(glyph, HeaderGlyph::Ellipsis) {
                gpui::PathBuilder::fill()
            } else {
                gpui::PathBuilder::stroke(px(1.85 * scale.max(0.75)))
            };
            match glyph {
                HeaderGlyph::AudioLines => {
                    for (x, y0, y1) in [
                        (2., 10., 13.),
                        (6., 6., 17.),
                        (10., 3., 21.),
                        (14., 8., 15.),
                        (18., 5., 18.),
                        (22., 10., 13.),
                    ] {
                        path.move_to(p(x, y0));
                        path.line_to(p(x, y1));
                    }
                }
                HeaderGlyph::MousePointer2 => {
                    path.move_to(p(4.04, 4.69));
                    path.line_to(p(4.69, 4.04));
                    path.line_to(p(20.69, 10.54));
                    path.line_to(p(20.63, 11.48));
                    path.line_to(p(14.50, 13.06));
                    path.line_to(p(13.06, 14.50));
                    path.line_to(p(11.48, 20.63));
                    path.line_to(p(10.54, 20.69));
                    path.close();
                }
                HeaderGlyph::AudioWaveform => {
                    path.move_to(p(2., 13.));
                    path.arc_to(radii(2.), px(0.), false, false, p(4., 11.));
                    path.line_to(p(4., 7.));
                    path.arc_to(radii(2.), px(0.), false, true, p(8., 7.));
                    path.line_to(p(8., 20.));
                    path.arc_to(radii(2.), px(0.), false, false, p(12., 20.));
                    path.line_to(p(12., 4.));
                    path.arc_to(radii(2.), px(0.), false, true, p(16., 4.));
                    path.line_to(p(16., 17.));
                    path.arc_to(radii(2.), px(0.), false, false, p(20., 17.));
                    path.line_to(p(20., 13.));
                    path.arc_to(radii(2.), px(0.), false, true, p(22., 11.));
                }
                HeaderGlyph::Settings2 => {
                    path.move_to(p(14., 17.));
                    path.line_to(p(5., 17.));
                    path.move_to(p(19., 7.));
                    path.line_to(p(10., 7.));
                    circle(&mut path, 17., 17., 3.);
                    circle(&mut path, 7., 7., 3.);
                }
                HeaderGlyph::Ellipsis => {
                    circle(&mut path, 5., 12., 1.45);
                    circle(&mut path, 12., 12., 1.45);
                    circle(&mut path, 19., 12., 1.45);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(dimension))
    .flex_none()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HeaderLayout {
    pub pad_left: f32,
    pub pad_right: f32,
    pub gap: f32,
    pub tabs_centered: bool,
    pub tabs_left: f32,
    pub tabs_right: f32,
    pub left_max: Option<f32>,
    pub right_max: Option<f32>,
    pub title_max: f32,
    pub show_workspace: bool,
}

pub(super) fn header_layout(width: f32, show_tabs: bool) -> HeaderLayout {
    let (pad_left, pad_right, gap, title_max) = if width > 1230. {
        (22., 27., 17., 240.)
    } else if width >= 900. {
        (16., 16., 12., 172.)
    } else if width >= 520. {
        (14., 14., 12., 172.)
    } else {
        (9., 9., 4., 140.)
    };
    let tabs_centered = show_tabs && width >= 900.;
    let nav_width = nav_metrics(width).size().0;
    let tabs_left = (width - nav_width) / 2.;
    let tabs_right = tabs_left + nav_width;
    let (left_max, right_max) = if tabs_centered {
        (
            Some((tabs_left - pad_left - gap).max(0.)),
            Some((width - tabs_right - pad_right - gap).max(0.)),
        )
    } else {
        (None, None)
    };
    HeaderLayout {
        pad_left,
        pad_right,
        gap,
        tabs_centered,
        tabs_left,
        tabs_right,
        left_max,
        right_max,
        title_max,
        show_workspace: width >= 980.,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HeaderShortcut {
    pub id: &'static str,
    pub label: &'static str,
    pub glyph: HeaderGlyph,
    pub screen_id: Option<usize>,
}

pub(super) fn header_shortcuts(live_meeting: bool) -> [HeaderShortcut; 5] {
    [
        HeaderShortcut {
            id: "top-meetings",
            label: if live_meeting {
                "Open live meeting"
            } else {
                "Meetings"
            },
            glyph: HeaderGlyph::AudioLines,
            screen_id: Some(if live_meeting { 24 } else { 23 }),
        },
        HeaderShortcut {
            id: "top-live-control",
            label: "Live Control",
            glyph: HeaderGlyph::MousePointer2,
            screen_id: Some(31),
        },
        HeaderShortcut {
            id: "top-voice",
            label: "Voice & audio",
            glyph: HeaderGlyph::AudioWaveform,
            screen_id: Some(28),
        },
        HeaderShortcut {
            id: "top-settings",
            label: "Settings",
            glyph: HeaderGlyph::Settings2,
            screen_id: Some(6),
        },
        HeaderShortcut {
            id: "top-commands",
            label: "Commands",
            glyph: HeaderGlyph::Ellipsis,
            screen_id: None,
        },
    ]
}

pub(super) fn show_header_shortcuts(width: f32, _has_session: bool) -> bool {
    width >= 950.
}

pub(super) fn shows_ops_nav_for(
    meeting_open: bool,
    chrome_proposal: bool,
    management_open: bool,
    system_open: bool,
    page: Page,
) -> bool {
    !meeting_open
        && !chrome_proposal
        && !management_open
        && !system_open
        && !matches!(
            page,
            Page::Settings | Page::Usage | Page::Sessions | Page::Workspaces
        )
}

pub(super) fn shows_view_tabs(tabs_fit: bool, chat: bool, has_dot_thread: bool) -> bool {
    tabs_fit && chat && !has_dot_thread
}

pub(super) fn roving(event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App) {
    match event.keystroke.key.as_str() {
        "right" | "down" => window.focus_next(cx),
        "left" | "up" => window.focus_prev(cx),
        _ => return,
    }
    cx.stop_propagation();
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

    pub(super) fn shows_ops_nav(&self) -> bool {
        shows_ops_nav_for(
            self.meeting.is_some(),
            self.chrome_proposal.is_some(),
            self.management_console.open.is_some(),
            self.system.is_some(),
            self.state.page,
        )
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
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.field_edge))
            .bg(rgb(if palette.daylight() {
                palette.sheet
            } else {
                mix(palette.sheet, palette.hover, 0.55)
            }))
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
                    div().flex().items_center().child(mode.label()),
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
                .rounded(px(8.))
                .font_family(crate::fonts::SANS_FAMILY)
                .text_size(px(nav.text))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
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
            .scene_probe("atelier-views")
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
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(palette.field_edge))
                    .bg(rgb(if palette.daylight() {
                        palette.recess
                    } else {
                        palette.canvas
                    })),
            )
            .child(filled)
            .child(buttons)
    }

    pub(super) fn top_bar(
        &self,
        state: &State,
        palette: ShellPalette,
        width: f32,
        animate: bool,
    ) -> Stateful<Div> {
        let header = crate::presentation::shell_header_height(width);
        let chat = chat_page_shown(
            state.page,
            self.system.is_some(),
            self.management_console.open.is_some(),
        );
        let session = state
            .chat
            .session
            .as_ref()
            .filter(|_| chat && state.dot_thread.is_none());
        let title = match (&state.dot_thread, session) {
            _ if self.system.is_some() => self.system.map(|tab| tab.page().to_owned()),
            _ if self.management_console.open.is_some() => Some("System".to_owned()),
            (Some(dot), _) if chat => Some(view::safe_text(dot.title())),
            (None, Some(row)) => Some(view::safe_text(&row.title)),
            _ if chat => Some("Sessions".to_owned()),
            _ if state.page == Page::Workspaces => Some("Project coordination".to_owned()),
            _ if state.page == Page::Settings && self.access_card.is_some() => {
                self.access_card.map(|card| card.group().to_owned())
            }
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
        let views_page =
            chat || (self.shows_ops_nav() && matches!(state.page, Page::Team | Page::Projects));
        let show_tabs = shows_view_tabs(tabs_fit, views_page, state.dot_thread.is_some());
        let layout = header_layout(width, show_tabs);
        let tabs_centered = layout.tabs_centered;
        let nav_size = nav_metrics(width).size();
        let live_meeting = state
            .meeting
            .room
            .as_ref()
            .is_some_and(crate::meeting::Room::active);
        let wide_shortcuts = width >= 1360.;
        let shortcut_slot = if wide_shortcuts { 32. } else { 28. };
        let shortcut_glyph = if wide_shortcuts { 18. } else { 16. };
        let shortcut_gap = if wide_shortcuts { 4. } else { 2. };
        let shortcuts = show_header_shortcuts(width, session.is_some()).then(|| {
            header_shortcuts(live_meeting).into_iter().map(|entry| {
                let active = match entry.id {
                    "top-meetings" => self.meeting.is_some(),
                    "top-live-control" => self.live.open_surface.is_some(),
                    "top-voice" => self.voice.lab.is_some(),
                    "top-settings" => state.page == Page::Settings,
                    "top-commands" => self.palette.is_open(),
                    _ => false,
                };
                let fg = if active {
                    palette.current_ink
                } else {
                    palette.secondary_ink
                };
                let icon_fg = if active { palette.accent_graphic } else { fg };
                let action = entry
                    .screen_id
                    .map_or(Action::Palette, Action::ComposerDestination);
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    entry.id.into(),
                    header_glyph(entry.glyph, shortcut_glyph, icon_fg),
                    entry.label.into(),
                    Some(active),
                    Rc::new(move || {
                        let _ = tx.try_send(action.clone());
                    }),
                )
                .tooltip(icons::hint(entry.label, palette))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(shortcut_slot))
                .p_0()
                .rounded(px(10.))
                .when(active, |btn| btn.bg(alpha(palette.accent_graphic, 0.12)))
                .when(!active, |btn| {
                    btn.hover(move |style| style.bg(rgb(palette.hover)))
                })
                .focus_visible(move |style| style.shadow(glow(palette)))
            })
        });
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
                    workspace.filter(|_| session.is_some() && layout.show_workspace),
                    |row, workspace| {
                        row.child(
                            div()
                                .flex_shrink(1.)
                                .min_w_0()
                                .max_w(px(if compact { 76. } else { 160. }))
                                .truncate()
                                .font_family(crate::fonts::MONO_FAMILY)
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
                            .flex_shrink(1.)
                            .min_w_0()
                            .max_w(px(layout.title_max))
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
        .px_1()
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
        let full_right =
            120. + if session.is_some() && width >= 1200. {
                140.
            } else {
                0.
            } + if show_header_shortcuts(width, session.is_some()) {
                5. * (shortcut_slot + shortcut_gap)
            } else {
                0.
            } + if session.is_some() && self.atelier_workspace() {
                128.
            } else {
                0.
            };
        let compact_bell = !wide_shortcuts || layout.right_max.is_some_and(|max| max < full_right);
        let bell = gpui_view::action_button_with_body(
            "atelier-bell".into(),
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(tokens::LABEL.size))
                .child(if compact_bell && !connected {
                    let glyph =
                        if failed || matches!(state.connection.phase, ui::ConnectionPhase::Idle) {
                            Icon::CloudOff
                        } else {
                            Icon::Refresh
                        };
                    icon(glyph, tokens::ICON_DENSE, activity_ink).into_any_element()
                } else {
                    status_dot_colored(
                        dot,
                        animate
                            && connected
                            && !attention
                            && session.is_some_and(|row| row.status_known && row.running),
                    )
                })
                .when(!compact_bell, |bell| {
                    bell.child(
                        div()
                            .max_w(px(240.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(activity_ink))
                            .child(activity.clone()),
                    )
                }),
            match (connected, compact_bell) {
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
        .px_1p5()
        .py_0()
        .when(compact_bell, |bell| {
            bell.w(px(tokens::CONTROL_DENSE))
                .px_0()
                .justify_center()
                .tooltip(icons::hint(&activity, palette))
        })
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
                .px_1p5()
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
                    .max_w_full()
                    .px_1()
                    .text_size(px(13.))
                    .line_height(px(tokens::LABEL.line))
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
            .pl(px(layout.pad_left))
            .pr(px(layout.pad_right))
            .flex()
            .flex_none()
            .items_center()
            .when(tabs_centered, |bar| bar.justify_between())
            .gap(px(layout.gap))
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
                    .when_some(layout.left_max, |side, max| side.max_w(px(max)))
                    .gap(px(if compact { 6. } else { 13. }))
                    .overflow_hidden()
                    .child(if tight {
                        brand_lockup(palette, 31.)
                    } else {
                        wordmark_for(palette, width)
                    })
                    .when(!tight, |side| {
                        side.child(
                            div()
                                .flex_none()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(18.))
                                .line_height(px(23.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child("/"),
                        )
                    })
                    .child(switcher),
            )
            .when(show_tabs && !tabs_centered, |bar| {
                bar.child(self.view_tabs(palette, width))
            })
            .child(
                side()
                    .scene_probe("main-header-right")
                    .when_some(layout.right_max, |side, max| side.max_w(px(max)))
                    .overflow_hidden()
                    .when(narrow, |side| side.flex_none())
                    .justify_end()
                    .gap(px(shortcut_gap))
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
                    .when(
                        width >= 1200. && (cost.is_some() || execution.is_some()),
                        |side| {
                            side.child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_end()
                                    .gap_x(px(shortcut_gap))
                                    .children(cost)
                                    .children(execution),
                            )
                        },
                    )
                    .when_some(shortcuts, |side, buttons| side.children(buttons))
                    .when(session.is_some() && self.atelier_workspace(), |side| {
                        side.child(self.panel_controls(width, palette))
                    }),
            )
            .when(tabs_centered, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .left(px(layout.tabs_left))
                        .top(px((header - nav_size.1) / 2.))
                        .child(self.view_tabs(palette, width)),
                )
            })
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
        let mut rows = Vec::new();
        let mut list = div()
            .id("session-rail")
            .relative()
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
                    rows.push(None);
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
                        rows.push(Some(entry.row.id.clone()));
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
                if let Some(error) = &state.sessions_error {
                    list = list.child(gpui_view::says(
                        div()
                            .px_2()
                            .pt_2()
                            .text_size(px(tokens::LABEL.size))
                            .text_color(rgb(palette.danger_ink)),
                        Role::Alert,
                        format!("Sessions could not refresh. {}", view::safe_text(error)),
                    ));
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
        let list = self.rail_scroll[usize::from(compact)]
            .track(list, rows, &state.sessions_search, self.rail_filter)
            .scene_probe("session-list");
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
        _animate: bool,
        width: f32,
        anchor: &CompletionAnchor,
    ) -> AnyElement {
        self.empty_atelier_workspace(state, palette, focused, width, anchor)
    }

    pub(super) fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.focus_handle(cx).contains_focused(window, cx)
    }

    pub(super) fn handle_ops_nav(
        &mut self,
        target: OpsNavTarget,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.open_screen_destination(target.screen_id(), window, cx);
    }

    pub(super) fn ops_nav(
        &self,
        state: &State,
        palette: ShellPalette,
        width: f32,
    ) -> Stateful<Div> {
        let counts = ops_nav_counts_from_facts(&self.footer_facts());
        let active = ops_nav_active(
            state.page,
            self.team_ops_route,
            self.companion.state.open,
            self.companion.state.tab,
            self.companion.usage_dock.is_some(),
        );
        let narrow = width <= 640.;
        let hide_icons = width <= 779.;
        let medium = width <= 1000.;
        let (pad_x, gap, item_pad) = if narrow {
            (6., 2., 2.)
        } else if width <= 850. {
            (8., 2., 6.)
        } else if medium {
            (14., 4., 8.)
        } else {
            ((width * 0.02).clamp(14., 35.), 7., 11.)
        };
        let mut bar = div()
            .id("ops-nav")
            .scene_probe("ops-nav")
            .role(Role::Group)
            .aria_label("Workspace navigation")
            .flex()
            .flex_none()
            .items_center()
            .w_full()
            .h(px(ops_nav_height(width)))
            .px(px(pad_x))
            .when(narrow, |bar| bar.grid().grid_cols(4).py(px(4.)))
            .when(hide_icons && !narrow, |bar| bar.justify_evenly())
            .gap(px(gap))
            .relative()
            .bg(rgb(palette.chrome))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgb(palette.divider)),
            );

        for target in OpsNavTarget::ALL {
            if target == OpsNavTarget::Context && !hide_icons {
                bar = bar.child(div().flex_1().min_w(px(8.)));
            }
            let selected = active == Some(target);
            let badge = match target {
                OpsNavTarget::Subagents => counts.subagents.map(|count| count.to_string()),
                OpsNavTarget::Shells => counts.shells.map(|count| {
                    if counts.partial_shells {
                        format!("{count}+")
                    } else {
                        count.to_string()
                    }
                }),
                OpsNavTarget::Context if narrow || width > 850. => {
                    counts.context_percent.map(|percent| format!("{percent}%"))
                }
                _ => None,
            };
            let fg = if selected {
                palette.current_ink
            } else {
                palette.secondary_ink
            };
            let tx = self.sender.clone();
            let item = gpui_view::action_button_with_body(
                target.id().into(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(if medium { 5. } else { 8. }))
                    .when(!hide_icons, |row| row.child(icon(target.icon(), 16., fg)))
                    .child(
                        div()
                            .text_size(px(if narrow {
                                12.
                            } else if medium {
                                13.
                            } else {
                                14.
                            }))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(fg))
                            .child(target.label()),
                    )
                    .when_some(badge, |row, value| {
                        row.child(
                            div()
                                .when(cfg!(feature = "visual-fixture"), |badge| {
                                    badge.scene_probe(&format!("{}-{value}", target.id()))
                                })
                                .px(px(if narrow { 3. } else { 6. }))
                                .py(px(1.))
                                .rounded(px(6.))
                                .bg(alpha(palette.accent_graphic, 0.12))
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.current_ink))
                                .child(value),
                        )
                    }),
                target.label().into(),
                Some(selected),
                Rc::new(move || {
                    let _ = tx.try_send(Action::OpsNav(target));
                }),
            )
            .flex()
            .items_center()
            .flex_none()
            .justify_center()
            .h(px(if narrow { 32. } else { 36. }))
            .px(px(item_pad))
            .py_0()
            .rounded(px(9.))
            .border_1()
            .border_color(if selected {
                rgb(palette.accent_line).into()
            } else {
                gpui::transparent_black()
            })
            .when(selected, |btn| btn.bg(rgb(palette.current)))
            .when(!selected, |btn| {
                btn.hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
            })
            .focus_visible(move |style| style.shadow(glow(palette)));
            bar = bar.child(item);
        }

        let screens_open = self.screen_index.index_open;
        let screens_fg = if screens_open {
            palette.ink
        } else {
            palette.note_graphic
        };
        let tx = self.sender.clone();
        let screens = gpui_view::action_button_with_body(
            "open-screen-index".into(),
            div()
                .flex()
                .items_center()
                .gap(px(if medium { 5. } else { 8. }))
                .child(icon(Icon::Grid, 16., screens_fg))
                .child(
                    div()
                        .text_size(px(if narrow {
                            12.
                        } else if medium {
                            13.
                        } else {
                            14.
                        }))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(screens_fg))
                        .child("Screens"),
                ),
            "Review all 135 screens".into(),
            Some(screens_open),
            Rc::new(move || {
                let _ = tx.try_send(Action::ScreenIndex(screen_index::Action::OpenIndex));
            }),
        )
        .flex()
        .items_center()
        .flex_none()
        .justify_center()
        .when(narrow, |button| button.col_span(2))
        .h(px(if narrow { 32. } else { 36. }))
        .px(px(item_pad))
        .py_0()
        .rounded(px(9.))
        .border_1()
        .border_color(alpha(palette.note_graphic, 0.34))
        .bg(alpha(palette.note_graphic, 0.14))
        .hover(move |style| style.bg(alpha(palette.note_graphic, 0.22)))
        .focus_visible(move |style| style.shadow(glow(palette)));
        bar.child(screens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{atelier::View, presentation::shell_palette};

    #[gpui::test]
    fn pagination_rail_remembers_each_filter_per_surface_until_a_new_search(
        cx: &mut gpui::TestAppContext,
    ) {
        #[derive(Default)]
        struct Directory {
            surfaces: [RailScroll; 2],
            compact: bool,
            filter: RailFilter,
            search: &'static str,
            inserted: bool,
        }

        impl Render for Directory {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut list = div()
                    .id("session-rail")
                    .relative()
                    .w(px(240.))
                    .h(px(120.))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll();
                let mut rows = Vec::new();
                for index in (if self.inserted { 0 } else { 1 })..=40 {
                    let id = format!("session-{index}");
                    rows.push(Some(id.clone()));
                    list = list.child(div().flex_none().h(px(24.)).debug_selector(|| id));
                }
                self.surfaces[usize::from(self.compact)].track(list, rows, self.search, self.filter)
            }
        }

        let (directory, cx) = cx.add_window_view(|_, _| Directory::default());
        let show = |cx: &mut gpui::VisualTestContext, compact, filter, search, inserted| {
            directory.update(cx, |view, cx| {
                view.compact = compact;
                view.filter = filter;
                view.search = search;
                view.inserted = inserted;
                cx.notify();
            });
            cx.run_until_parked();
            cx.debug_bounds("session-10").unwrap().top()
        };
        let filters = [
            RailFilter::All,
            RailFilter::Running,
            RailFilter::Idle,
            RailFilter::Waiting,
        ];
        let top = show(cx, false, RailFilter::All, "", false);
        let mut saved = Vec::new();
        for compact in [false, true] {
            for filter in filters {
                assert_eq!(show(cx, compact, filter, "", false), top);
                let distance = px(139. + saved.len() as f32 * 11.);
                cx.simulate_event(gpui::ScrollEvent {
                    position: point(px(50.), px(55.)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), -distance)),
                    ..Default::default()
                });
                cx.run_until_parked();
                let y = cx.debug_bounds("session-10").unwrap().top();
                assert_eq!(y, top - distance);
                saved.push((compact, filter, y));
            }
        }
        for inserted in [false, true] {
            for &(compact, filter, y) in &saved {
                assert_eq!(
                    show(cx, compact, filter, "", inserted),
                    y,
                    "compact={compact} {filter:?}, inserted={inserted}"
                );
            }
        }
        for compact in [false, true] {
            assert_eq!(show(cx, compact, RailFilter::Running, "other", false), top);
            for filter in filters {
                assert_eq!(
                    show(cx, compact, filter, "", false),
                    top,
                    "a new search starts at the top"
                );
            }
        }
    }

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
        for width in [950., 1363., 1440.] {
            let nav = nav_metrics(width);
            assert_eq!(nav.widths, [110., 109., 110.]);
            assert_eq!((nav.text, nav.tab), (15., 32.));
            assert_eq!(
                nav.size(),
                (339., 42.),
                "339 by 42 centered v3 control at {width}"
            );
            assert_eq!(nav.starts(), [0., 110., 219.]);
        }
    }

    #[test]
    fn the_view_nav_narrows_in_two_steps_without_icons() {
        assert_eq!(nav_metrics(900.).widths, [110., 109., 110.]);
        let medium = nav_metrics(899.9);
        assert_eq!(medium.widths, [87.; 3]);
        assert_eq!((medium.text, medium.tab), (13., 32.));
        assert_eq!(medium.size(), (271., 42.));
        assert_eq!(nav_metrics(590.1).widths, [87.; 3]);
        let compact = nav_metrics(590.);
        assert_eq!((compact.text, compact.tab), (13., 26.));
        assert_eq!(compact.size().1, 36.);
        assert!(compact.size().0 < medium.size().0);
        assert_eq!(nav_metrics(f32::NAN).widths, compact.widths);
    }

    #[test]
    fn the_filled_tab_sits_under_the_selected_button_and_glides_between_them() {
        let nav = nav_metrics(1440.);
        assert_eq!(nav.place(0.), (5., 110.));
        assert_eq!(nav.place(1.), (115., 109.));
        assert_eq!(nav.place(2.), (224., 110.));
        assert_eq!(nav.place(0.5), (60., 109.5));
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

pub(super) fn chat_page_shown(page: Page, system: bool, management: bool) -> bool {
    page == Page::Chat && !system && !management
}

#[cfg(test)]
mod chat_page_tests {
    use super::*;

    #[test]
    fn a_management_page_over_the_conversation_hides_its_header_and_inspector() {
        assert!(chat_page_shown(Page::Chat, false, false));
        assert!(!chat_page_shown(Page::Chat, false, true));
        assert!(!chat_page_shown(Page::Chat, true, false));
        assert!(!chat_page_shown(Page::Sessions, false, false));
    }
}

#[cfg(test)]
mod brand_tests {
    use super::*;

    #[test]
    fn the_chrome_mark_is_the_canonical_pixel_y_geometry() {
        let canonical = include_str!("../../../../assets/brand/ycoding-mark.svg");
        assert!(
            canonical.contains(
                r##"d="M40 40h32v64H40zm144 0h32v64h-32zM40 112h64v64H72v-32H40zm112 0h64v32h-32v32h-32zm-40 72h32v32h-32z""##
            ),
            "canonical mark uses the v3 pixel-Y path"
        );
        assert!(
            canonical.contains(r##"fill="#67D7A4""##),
            "canonical mark uses brand green"
        );
        assert_eq!(
            BRAND_PIXELS,
            [
                (40., 40., 32., 64.),
                (184., 40., 32., 64.),
                (40., 112., 32., 32.),
                (72., 112., 32., 64.),
                (152., 112., 32., 64.),
                (184., 112., 32., 32.),
                (112., 184., 32., 32.),
            ]
        );
        assert_eq!(WORDMARK, "YCoding");
    }

    #[test]
    fn view_tabs_show_on_empty_chat_and_hide_outside_chat_or_in_dot_threads() {
        assert!(shows_view_tabs(true, true, false));
        assert!(!shows_view_tabs(false, true, false));
        assert!(!shows_view_tabs(true, false, false));
        assert!(!shows_view_tabs(true, true, true));
    }

    #[test]
    fn header_layout_reserves_centered_tabs_without_title_overlap() {
        let wide = header_layout(1363., true);
        assert_eq!((wide.pad_left, wide.pad_right, wide.gap), (22., 27., 17.));
        assert!(wide.tabs_centered);
        assert_eq!((wide.tabs_left, wide.tabs_right), (512., 851.));
        assert_eq!(wide.left_max, Some(473.));
        assert_eq!(wide.right_max, Some(468.));
        assert_eq!(wide.title_max, 240.);
        assert!(wide.show_workspace);
        assert!(wide.pad_left + wide.left_max.unwrap() + wide.gap <= wide.tabs_left);
        assert!(wide.tabs_right + wide.gap + wide.right_max.unwrap() <= 1363. - wide.pad_right);

        for width in [900., 950., 1100., 1230., 1280., 1440.] {
            let layout = header_layout(width, true);
            assert!(layout.tabs_centered, "centered at {width}");
            assert!(
                layout.pad_left + layout.left_max.unwrap() + layout.gap <= layout.tabs_left + 0.01,
                "left side never enters tabs at {width}"
            );
            assert!(
                layout.tabs_right + layout.gap + layout.right_max.unwrap()
                    <= width - layout.pad_right + 0.01,
                "right side never enters tabs at {width}"
            );
        }

        let mid = header_layout(1230., true);
        assert_eq!((mid.pad_left, mid.pad_right, mid.gap), (16., 16., 12.));
        assert_eq!(mid.title_max, 172.);
        assert!(!header_layout(979., true).show_workspace);

        let narrow = header_layout(700., true);
        assert!(!narrow.tabs_centered);
        assert_eq!(narrow.left_max, None);
        assert_eq!(crate::presentation::shell_header_height(700.), 54.);
        assert_eq!(crate::presentation::shell_header_height(701.), 65.);
    }

    #[test]
    fn brand_mark_preserves_canonical_256_viewbox_padding() {
        let first = brand_pixel_rect(35., BRAND_PIXELS[0]);
        let last = brand_pixel_rect(35., BRAND_PIXELS[6]);
        let scale = 35. / 256.;
        assert!((first.0 - 40. * scale).abs() < 0.001);
        assert!((first.1 - 40. * scale).abs() < 0.001);
        assert!((first.2 - 32. * scale).abs() < 0.001);
        assert!((first.3 - 64. * scale).abs() < 0.001);
        assert!(((last.1 + last.3) - 216. * scale).abs() < 0.001);
        assert!(((first.1 + (last.1 + last.3)) / 2. - 17.5).abs() < 0.001);
    }

    #[test]
    fn header_shortcuts_route_to_real_surfaces_and_fit_breakpoints() {
        let idle = header_shortcuts(false);
        assert_eq!(
            idle.map(|item| (item.id, item.glyph, item.screen_id)),
            [
                ("top-meetings", HeaderGlyph::AudioLines, Some(23)),
                ("top-live-control", HeaderGlyph::MousePointer2, Some(31)),
                ("top-voice", HeaderGlyph::AudioWaveform, Some(28)),
                ("top-settings", HeaderGlyph::Settings2, Some(6)),
                ("top-commands", HeaderGlyph::Ellipsis, None),
            ]
        );
        assert_eq!(header_shortcuts(true)[0].screen_id, Some(24));
        assert!(show_header_shortcuts(1363., false));
        assert!(show_header_shortcuts(950., false));
        assert!(!show_header_shortcuts(949., false));
        assert!(show_header_shortcuts(1363., true));
        assert!(show_header_shortcuts(950., true));
        assert!(!show_header_shortcuts(949., true));
    }

    #[test]
    fn ops_nav_hides_on_usage_settings_and_session_library_while_keeping_projects_and_home() {
        for hidden in [
            Page::Settings,
            Page::Usage,
            Page::Sessions,
            Page::Workspaces,
        ] {
            assert!(
                !shows_ops_nav_for(false, false, false, false, hidden),
                "{hidden:?} must hide ops-nav"
            );
        }
        for visible in [Page::Chat, Page::Projects, Page::Team] {
            assert!(
                shows_ops_nav_for(false, false, false, false, visible),
                "{visible:?} must keep ops-nav"
            );
        }
        assert!(!shows_ops_nav_for(true, false, false, false, Page::Chat));
        assert!(!shows_ops_nav_for(false, true, false, false, Page::Chat));
        assert!(!shows_ops_nav_for(false, false, true, false, Page::Chat));
        assert!(!shows_ops_nav_for(false, false, false, true, Page::Chat));
    }

    #[test]
    fn ops_nav_targets_match_v3_order_and_real_screen_routes() {
        let summary: Vec<(&str, usize)> = OpsNavTarget::ALL
            .into_iter()
            .map(|target| (target.label(), target.screen_id()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Projects", 7),
                ("Team", 8),
                ("Subagents", 9),
                ("Shells", 10),
                ("Context", 14),
                ("Usage", 16),
            ]
        );
        assert_eq!(ops_nav_height(1363.), 51.);
        assert_eq!(ops_nav_height(640.1), 51.);
        assert_eq!(ops_nav_height(640.), 80.);
        assert_eq!(ops_nav_height(639.9), 80.);
    }

    #[test]
    fn ops_nav_active_tracks_pages_team_subroutes_and_context_tab() {
        assert_eq!(
            ops_nav_active(
                Page::Projects,
                None,
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Projects)
        );
        assert_eq!(
            ops_nav_active(
                Page::Team,
                None,
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Team)
        );
        assert_eq!(
            ops_nav_active(
                Page::Team,
                Some(screen_index::TeamOpsRoute::Subagents),
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Subagents)
        );
        assert_eq!(
            ops_nav_active(
                Page::Team,
                Some(screen_index::TeamOpsRoute::Shells),
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Shells)
        );
        assert_eq!(
            ops_nav_active(
                Page::Team,
                Some(screen_index::TeamOpsRoute::AgentDetail),
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Subagents)
        );
        assert_eq!(
            ops_nav_active(Page::Chat, None, true, crate::companion::Tab::Context, true),
            Some(OpsNavTarget::Usage)
        );
        assert_eq!(
            ops_nav_active(
                Page::Usage,
                None,
                false,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Usage)
        );
        assert_eq!(
            ops_nav_active(
                Page::Chat,
                None,
                true,
                crate::companion::Tab::Context,
                false
            ),
            Some(OpsNavTarget::Context)
        );
        assert_eq!(
            ops_nav_active(
                Page::Chat,
                None,
                false,
                crate::companion::Tab::Context,
                false
            ),
            None
        );
        assert_eq!(
            ops_nav_active(
                Page::Chat,
                None,
                true,
                crate::companion::Tab::Activity,
                false
            ),
            None
        );
    }

    #[test]
    fn ops_nav_counts_never_fabricate_values_on_empty_facts() {
        let empty = ops_nav_counts_from_facts(&super::super::footer::Facts::default());
        assert_eq!(empty.subagents, None);
        assert_eq!(empty.shells, None);
        assert!(!empty.partial_shells);
        assert_eq!(empty.context_percent, None);

        let populated = ops_nav_counts_from_facts(&super::super::footer::Facts {
            subagents: Some(2),
            shells: Some(1),
            partial_shells: true,
            context: Some(42),
            ..Default::default()
        });
        assert_eq!(populated.subagents, Some(2));
        assert_eq!(populated.shells, Some(1));
        assert!(populated.partial_shells);
        assert_eq!(populated.context_percent, Some(42));
    }
}
