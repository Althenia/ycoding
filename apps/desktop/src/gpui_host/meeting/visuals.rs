use super::super::{icons, motion, shell};
use crate::{
    gpui_view::SceneProbe,
    meeting::{Segment, SourceKind},
    presentation::ShellPalette,
};
use gpui::{
    AnyElement, Bounds, Div, FontWeight, PathBuilder, Pixels, SharedString, Stateful, Window,
    canvas, div, point, prelude::*, px, rgb, size,
};
use std::{f32::consts::PI, rc::Rc, time::Duration};

fn blend_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let lerp = |shift: u32| -> u32 {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        (x + (y - x) * t).round().clamp(0., 255.) as u32
    };
    (lerp(16) << 16) | (lerp(8) << 8) | lerp(0)
}

pub(super) fn actor_ink(source: Option<&str>, palette: ShellPalette) -> u32 {
    match source {
        Some("microphone") => palette.note_graphic,
        Some("chat") => palette.info_graphic,
        Some("gap") => palette.warning_ink,
        _ => palette.accent_graphic,
    }
}

pub(super) fn byline_badge(source: Option<&str>, palette: ShellPalette) -> Div {
    let color = actor_ink(source, palette);
    let bg: gpui::Hsla = match source {
        Some("gap") => shell::alpha(palette.warning_tonal, 1.),
        _ => shell::alpha(color, 0.14),
    };
    let icon = match source {
        Some("microphone") => icons::Icon::Microphone,
        Some("chat") => icons::Icon::Chat,
        Some("gap") => icons::Icon::Activity,
        Some("system") => icons::Icon::Activity,
        _ => icons::Icon::Lines,
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(33.))
        .rounded_full()
        .bg(bg)
        .child(icons::icon(icon, 15., color))
}

pub(super) fn source_icon(source: SourceKind) -> icons::Icon {
    match source {
        SourceKind::SystemAudio => icons::Icon::Activity,
        SourceKind::MeetTab => icons::Icon::Lines,
    }
}

pub(super) fn divider_v(height: f32, palette: ShellPalette) -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(px(height))
        .bg(rgb(palette.divider))
}

pub(super) fn controls_card(palette: ShellPalette, paused: bool, lost: bool) -> Div {
    let warn = paused || lost;
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(20.))
        .min_h(px(84.))
        .w_full()
        .px(px(24.))
        .py(px(15.))
        .rounded(px(19.))
        .border_1()
        .border_color(if warn {
            shell::alpha(palette.warning_graphic, 0.45)
        } else {
            shell::alpha(palette.divider, 1.)
        })
        .bg(rgb(if warn {
            palette.warning_tonal
        } else {
            palette.sheet
        }))
        .shadow(shell::raised(palette))
}

pub(super) fn notes_card(palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .min_h_0()
        .rounded(px(21.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.sheet))
        .px(px(18.))
        .pb(px(18.))
}

pub(super) fn dot_sky(palette: ShellPalette) -> AnyElement {
    let dot_color = palette.dot;
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width).max(1.);
            let h = f32::from(bounds.size.height).max(1.);
            let step = 22.;
            let mut y = 10.;
            while y < h {
                let fade = if y < h * 0.35 {
                    1.
                } else {
                    (1. - (y - h * 0.35) / (h * 0.63)).clamp(0., 1.)
                };
                if fade > 0.02 {
                    let color = shell::alpha(dot_color, fade * 0.85);
                    let mut x = 10.;
                    while x < w {
                        window.paint_quad(gpui::fill(
                            Bounds::new(point(px(ox + x), px(oy + y)), size(px(2.), px(2.))),
                            color,
                        ));
                        x += step;
                    }
                }
                y += step;
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .h(px(340.))
    .into_any_element()
}

fn paint_ribbon(window: &mut Window, bounds: Bounds<Pixels>, palette: ShellPalette, phase: f32) {
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(1.);
    let h = f32::from(bounds.size.height).max(1.);
    let curves = 38usize;
    let steps = 160usize;
    let start_rgb = palette.accent_graphic;
    let end_rgb = palette.info_graphic;
    let alpha_scale = if palette.daylight() { 0.82 } else { 1.0 };

    for j in 0..curves {
        let k = j as f32 / (curves - 1) as f32;
        let t = k * 2. - 1.;
        let mut path = PathBuilder::stroke(px(0.9));
        for i in 0..=steps {
            let z = i as f32 / steps as f32;
            let env = (PI * z).sin().max(0.).powf(1.65);
            let v = 0.54 * ((z * 4.2 + t * 0.46) * PI - 1.35 + 0.58 * phase.sin()).sin()
                + 0.22 * ((z * 7.3 - t * 0.65) * PI + 0.2 + phase * 1.3).sin()
                + 0.27 * (z * 2.2 * PI + t * 1.9 - phase * 0.83).cos();
            let x = ox + 7. + z * (w - 14.).max(1.);
            let y = oy + h * 0.52 + h * 0.44 * env * v;
            if i == 0 {
                path.move_to(point(px(x), px(y)));
            } else {
                path.line_to(point(px(x), px(y)));
            }
        }
        let wave_a = 0.5 + 0.5 * (t * PI * 1.7 + 0.9 + phase).cos();
        let opacity = (0.24 + 0.58 * wave_a * wave_a) * alpha_scale;
        let color = blend_rgb(start_rgb, end_rgb, k);
        if let Ok(built) = path.build() {
            window.paint_path(built, shell::alpha(color, opacity));
        }
    }
}

pub(super) fn wave_ribbon(palette: ShellPalette, animate: bool) -> AnyElement {
    if animate {
        motion::cycle(
            gpui::ElementId::Name("meeting-ribbon-anim".into()),
            Duration::from_millis(7400),
            move |delta| {
                let phase = delta * std::f32::consts::TAU;
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint_ribbon(window, bounds, palette, phase),
                )
                .w_full()
                .max_w(px(670.))
                .h(px(164.))
            },
        )
    } else {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| paint_ribbon(window, bounds, palette, 0.),
        )
        .w_full()
        .max_w(px(670.))
        .h(px(164.))
        .into_any_element()
    }
}

fn bar_ratio(
    index: usize,
    count: usize,
    seed: usize,
    phase: f32,
    moving: bool,
    still: bool,
) -> f32 {
    if still {
        return 0.14;
    }
    let a = index as f32 / count.max(1) as f32;
    let t = a * PI;
    let env = t.sin().max(0.).sqrt();
    let f1 = if count < 24 { 2.0 } else { 2.7 };
    let base = (0.08
        + 0.76
            * env
            * (0.35 + 0.65 * (t * f1 + seed as f32).sin().powi(2))
            * (0.3 + 0.7 * (13. * index as f32 + seed as f32).sin().powi(2)))
    .clamp(0.08, 0.94);
    if !moving {
        return base;
    }
    let wobble = 0.55
        + 0.45
            * (phase + index as f32 * 0.62 + seed as f32 * 0.37)
                .sin()
                .abs();
    (base * wobble).clamp(0.12, 0.96)
}

fn paint_meter(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    count: usize,
    seed: usize,
    palette: ShellPalette,
    motion_phase: Option<f32>,
    still: bool,
) {
    let moving = motion_phase.is_some();
    let phase = motion_phase.unwrap_or_default();
    if count == 0 {
        return;
    }
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(1.);
    let h = f32::from(bounds.size.height).max(1.);
    let gap = 2.;
    let bar_w = ((w - gap * (count.saturating_sub(1) as f32)) / count as f32).max(1.5);
    let color = if still {
        shell::alpha(palette.tertiary_ink, 0.35)
    } else if moving {
        shell::alpha(palette.accent_graphic, 0.9)
    } else {
        shell::alpha(palette.accent_graphic, 0.58)
    };
    for i in 0..count {
        let ratio = bar_ratio(i, count, seed, phase, moving, still);
        let bar_h = (h * ratio).max(2.);
        let x = ox + i as f32 * (bar_w + gap);
        let y = oy + (h - bar_h) * 0.5;
        window.paint_quad(gpui::fill(
            Bounds::new(point(px(x), px(y)), size(px(bar_w), px(bar_h))),
            color,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn level_meter(
    id: &'static str,
    count: usize,
    seed: usize,
    width: Option<f32>,
    height: f32,
    palette: ShellPalette,
    moving: bool,
    still: bool,
) -> AnyElement {
    let apply_size = |el: gpui::Canvas<()>| -> gpui::Canvas<()> {
        let el = el.h(px(height)).flex_none();
        match width {
            Some(w) => el.w(px(w)),
            None => el.w_full().flex_1(),
        }
    };
    if moving {
        motion::cycle(
            gpui::ElementId::Name(id.into()),
            Duration::from_millis(1400),
            move |delta| {
                let phase = delta * std::f32::consts::TAU;
                apply_size(canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_meter(window, bounds, count, seed, palette, Some(phase), false)
                    },
                ))
            },
        )
    } else {
        apply_size(canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                paint_meter(window, bounds, count, seed, palette, None, still)
            },
        ))
        .into_any_element()
    }
}

pub(super) fn section_kicker(text: impl Into<SharedString>, palette: ShellPalette) -> Div {
    shell::mono()
        .text_size(px(11.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(palette.secondary_ink))
        .child(text.into())
}

pub(super) fn stamp_chip(
    id: impl Into<String>,
    text: impl Into<SharedString>,
    on_click: Rc<dyn Fn()>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let id = id.into();
    let selector = id.clone();
    let label: SharedString = text.into();
    let on_key = on_click.clone();
    div()
        .id(id.clone())
        .debug_selector(move || selector.clone())
        .scene_probe(&id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .px(px(9.))
        .py(px(3.))
        .min_h(px(24.))
        .rounded(px(6.))
        .border_1()
        .border_color(shell::alpha(palette.accent_graphic, 0.3))
        .bg(rgb(palette.recess))
        .text_color(rgb(palette.accent_graphic))
        .text_size(px(12.))
        .font_family(crate::fonts::MONO_FAMILY)
        .cursor_pointer()
        .tab_stop(true)
        .focusable()
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
        .hover(move |style| style.bg(shell::alpha(palette.accent_graphic, 0.14)))
        .aria_label(label.clone())
        .child(label)
        .on_click(move |_, _, _| on_click())
        .on_key_down(move |event, _, cx| {
            if !event.keystroke.modifiers.modified()
                && matches!(event.keystroke.key.as_str(), "enter" | "space")
            {
                on_key();
                cx.stop_propagation();
            }
        })
}

pub(super) fn underline_tab(
    id: impl Into<String>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: Rc<dyn Fn()>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let id = id.into();
    let selector = id.clone();
    let text: SharedString = label.into();
    let on_key = on_click.clone();
    div()
        .id(id.clone())
        .debug_selector(move || selector.clone())
        .scene_probe(&id)
        .role(gpui::Role::Tab)
        .aria_label(text.clone())
        .flex()
        .flex_none()
        .items_center()
        .min_h(px(46.))
        .px(px(4.))
        .border_b_2()
        .border_color(if active {
            shell::alpha(palette.accent_graphic, 1.)
        } else {
            shell::alpha(palette.divider, 0.)
        })
        .text_size(px(15.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(rgb(if active {
            palette.ink
        } else {
            palette.secondary_ink
        }))
        .cursor_pointer()
        .tab_stop(true)
        .focusable()
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
        .hover(move |style| style.text_color(rgb(palette.ink)))
        .child(text)
        .on_click(move |_, _, _| on_click())
        .on_key_down(move |event, _, cx| {
            if !event.keystroke.modifiers.modified()
                && matches!(event.keystroke.key.as_str(), "enter" | "space")
            {
                on_key();
                cx.stop_propagation();
            }
        })
}

pub(super) fn clock_label(ms: Option<u64>) -> String {
    ms.map_or_else(
        || "--:--".to_owned(),
        |time| format!("{:02}:{:02}", time / 60_000, (time / 1_000) % 60),
    )
}

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "about", "our", "your", "who", "what",
    "when", "where", "why", "how", "did", "does", "are", "was", "were", "will", "have", "has",
    "had", "can", "not", "into", "out", "any", "all",
];

pub(super) fn match_evidence<'a>(segments: &'a [Segment], query: &str) -> Vec<&'a Segment> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let lowered = trimmed.to_ascii_lowercase();
    let eligible = || {
        segments.iter().filter(|seg| {
            seg.source.as_deref() != Some("gap")
                && !seg.text.trim().is_empty()
                && !seg.id.trim().is_empty()
        })
    };
    let direct: Vec<_> = eligible()
        .filter(|seg| seg.text.to_ascii_lowercase().contains(&lowered))
        .take(5)
        .collect();
    if !direct.is_empty() {
        return direct;
    }
    let terms: Vec<_> = lowered
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.len() >= 3 && !STOPWORDS.contains(word))
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let scored: Vec<(&Segment, usize)> = eligible()
        .filter_map(|seg| {
            let haystack = seg.text.to_ascii_lowercase();
            let hits = terms
                .iter()
                .filter(|word| haystack.contains(**word))
                .count();
            (hits > 0).then_some((seg, hits))
        })
        .collect();
    let best = scored.iter().map(|(_, hits)| *hits).max().unwrap_or(0);
    scored
        .into_iter()
        .filter(|(_, hits)| *hits == best)
        .take(5)
        .map(|(seg, _)| seg)
        .collect()
}
