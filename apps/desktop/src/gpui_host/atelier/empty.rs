use gpui::{Bounds, FontWeight, Role, Stateful, canvas as drawing, point, size};

use super::icons::{Icon, icon};
use super::*;
use crate::atelier::View;
use crate::gpui_view::SceneProbe;
use crate::presentation::{ShellPalette, tokens};

const TWO_COL_MIN: f32 = 760.;
const RECENT_LIMIT: usize = 4;

type MountainLayer = (u32, u32, &'static [(f32, f32)]);

const MOUNTAIN_LAYERS: [MountainLayer; 4] = [
    (
        0x393d67,
        0xb8c0d8,
        &[
            (0., 68.),
            (12., 68.),
            (12., 63.),
            (22., 63.),
            (22., 59.),
            (32., 59.),
            (32., 54.),
            (44., 54.),
            (44., 49.),
            (54., 49.),
            (54., 53.),
            (64., 53.),
            (64., 57.),
            (80., 57.),
            (80., 61.),
            (92., 61.),
            (92., 55.),
            (101., 55.),
            (101., 50.),
            (111., 50.),
            (111., 44.),
            (123., 44.),
            (123., 38.),
            (132., 38.),
            (132., 33.),
            (144., 33.),
            (144., 39.),
            (153., 39.),
            (153., 45.),
            (162., 45.),
            (162., 49.),
            (172., 49.),
            (172., 54.),
            (182., 54.),
            (182., 60.),
            (199., 60.),
            (199., 54.),
            (206., 54.),
            (206., 48.),
            (217., 48.),
            (217., 43.),
            (226., 43.),
            (226., 38.),
            (231., 38.),
            (231., 33.),
            (244., 33.),
            (244., 38.),
            (255., 38.),
            (255., 44.),
            (263., 44.),
            (263., 50.),
            (271., 50.),
            (271., 55.),
            (281., 55.),
            (281., 61.),
            (294., 61.),
            (294., 55.),
            (300., 55.),
            (300., 100.),
            (0., 100.),
        ],
    ),
    (
        0x455f71,
        0x9fb8c9,
        &[
            (0., 58.),
            (10., 58.),
            (10., 53.),
            (21., 53.),
            (21., 59.),
            (30., 59.),
            (30., 65.),
            (44., 65.),
            (44., 71.),
            (58., 71.),
            (58., 77.),
            (83., 77.),
            (83., 72.),
            (96., 72.),
            (96., 68.),
            (106., 68.),
            (106., 64.),
            (116., 64.),
            (116., 59.),
            (126., 59.),
            (126., 54.),
            (138., 54.),
            (138., 58.),
            (154., 58.),
            (154., 63.),
            (163., 63.),
            (163., 67.),
            (176., 67.),
            (176., 73.),
            (208., 73.),
            (208., 69.),
            (221., 69.),
            (221., 63.),
            (234., 63.),
            (234., 57.),
            (246., 57.),
            (246., 52.),
            (258., 52.),
            (258., 46.),
            (271., 46.),
            (271., 42.),
            (286., 42.),
            (286., 36.),
            (294., 36.),
            (294., 31.),
            (300., 31.),
            (300., 100.),
            (0., 100.),
        ],
    ),
    (
        0x22494f,
        0x7ea5a8,
        &[
            (0., 71.),
            (22., 71.),
            (22., 75.),
            (44., 75.),
            (44., 80.),
            (69., 80.),
            (69., 84.),
            (109., 84.),
            (109., 79.),
            (130., 79.),
            (130., 74.),
            (143., 74.),
            (143., 69.),
            (160., 69.),
            (160., 65.),
            (177., 65.),
            (177., 61.),
            (191., 61.),
            (191., 57.),
            (206., 57.),
            (206., 62.),
            (219., 62.),
            (219., 67.),
            (235., 67.),
            (235., 73.),
            (252., 73.),
            (252., 79.),
            (270., 79.),
            (270., 86.),
            (300., 86.),
            (300., 100.),
            (0., 100.),
        ],
    ),
    (
        0x142930,
        0x5a7f84,
        &[
            (0., 85.),
            (50., 85.),
            (50., 91.),
            (90., 91.),
            (90., 96.),
            (150., 96.),
            (150., 93.),
            (173., 93.),
            (173., 89.),
            (185., 89.),
            (185., 86.),
            (206., 86.),
            (206., 82.),
            (218., 82.),
            (218., 78.),
            (240., 78.),
            (240., 74.),
            (252., 74.),
            (252., 70.),
            (261., 70.),
            (261., 66.),
            (277., 66.),
            (277., 62.),
            (286., 62.),
            (286., 57.),
            (300., 57.),
            (300., 100.),
            (0., 100.),
        ],
    ),
];

const SUN_POLYGON: [(f32, f32); 22] = [
    (192., 22.),
    (204., 22.),
    (204., 24.),
    (209., 24.),
    (209., 27.),
    (212., 27.),
    (212., 31.),
    (215., 31.),
    (215., 36.),
    (217., 36.),
    (217., 47.),
    (215., 47.),
    (215., 51.),
    (181., 51.),
    (181., 36.),
    (183., 36.),
    (183., 30.),
    (186., 30.),
    (186., 26.),
    (189., 26.),
    (189., 24.),
    (192., 24.),
];

const SUN_STRIPES: [(f32, f32, f32, f32); 3] = [
    (181., 38., 37., 2.),
    (179., 43., 40., 2.),
    (181., 48., 34., 2.),
];

const CLOUDS: [(f32, f32, f32, f32); 6] = [
    (146., 31., 16., 2.),
    (167., 31., 6., 2.),
    (102., 22., 26., 2.),
    (115., 19., 17., 2.),
    (229., 31., 33., 2.),
    (237., 28., 12., 2.),
];

const PINE_TREES: [f32; 9] = [48., 82., 107., 147., 171., 235., 250., 273., 290.];

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) struct EmptySummary {
    pub eyebrow: &'static str,
    pub headline: String,
    pub detail: String,
    pub tone: shell::Tone,
}

struct FocusLayout {
    banner_width: f32,
    compact: bool,
}

pub(in crate::gpui_host) fn empty_view_id(view: View) -> &'static str {
    match view {
        View::Focus => "empty-focus-view",
        View::Canvas => "empty-board-view",
        View::Timeline => "empty-timeline-view",
    }
}

pub(in crate::gpui_host) fn empty_summary(state: &State) -> EmptySummary {
    let connected = state.connection.revision().is_some();
    if !connected {
        return EmptySummary {
            eyebrow: "DISCONNECTED",
            headline: "Connect to start".into(),
            detail: view::connection_status(&state.connection),
            tone: shell::Tone::Waiting,
        };
    }
    let repos = view::displayable(&state.chat.directories, &state.connection).map(Vec::len);
    let ordinary = view::displayable(&state.sessions, &state.connection).map(|page| {
        page.items
            .iter()
            .filter(|row| row.ordinary && !row.archived)
            .collect::<Vec<_>>()
    });
    let running = ordinary
        .as_ref()
        .map(|rows| {
            rows.iter()
                .filter(|row| row.status_known && row.running)
                .count()
        })
        .unwrap_or(0);
    let session_count = ordinary.as_ref().map(Vec::len);
    let mut parts = Vec::new();
    if let Some(count) = repos {
        parts.push(format!(
            "{count} {}",
            if count == 1 {
                "repository"
            } else {
                "repositories"
            }
        ));
    }
    match session_count {
        Some(0) => parts.push("No sessions yet".into()),
        Some(1) => parts.push("1 session".into()),
        Some(count) => parts.push(format!("{count} sessions")),
        None => {}
    }
    let detail = if parts.is_empty() {
        "Connected workspace".into()
    } else {
        parts.join(" · ")
    };
    if running > 0 {
        EmptySummary {
            eyebrow: "RUNNING NOW",
            headline: if running == 1 {
                "1 active session".into()
            } else {
                format!("{running} active sessions")
            },
            detail,
            tone: shell::Tone::Running,
        }
    } else if state.chat.session.is_none() && session_count.is_some_and(|count| count > 0) {
        EmptySummary {
            eyebrow: "WORKSPACE READY",
            headline: "Ready for a new session".into(),
            detail,
            tone: shell::Tone::Idle,
        }
    } else {
        EmptySummary {
            eyebrow: "WORKSPACE IDLE",
            headline: "No active tasks".into(),
            detail,
            tone: shell::Tone::Idle,
        }
    }
}

fn scenery_stops(palette: ShellPalette) -> (u32, u32) {
    if palette.daylight() {
        (0xdde6f2, 0xede6f4)
    } else {
        (0x182128, 0x272644)
    }
}

fn rgb_blend(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let mix = |shift: u32| -> u32 {
        let av = ((a >> shift) & 0xff) as f32;
        let bv = ((b >> shift) & 0xff) as f32;
        (av + (bv - av) * t).round().clamp(0., 255.) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

fn scenery_bg_at(palette: ShellPalette, t: f32) -> u32 {
    let (start, end) = scenery_stops(palette);
    let u = ((t - 0.05) / 0.95).clamp(0., 1.);
    rgb_blend(start, end, u)
}

fn scenery_mountain_width(banner_width: f32) -> f32 {
    let w = banner_width.max(0.);
    if w <= 390. {
        w * 0.53
    } else {
        (w * 0.62).min(400.)
    }
}

fn scenery_headline_size(banner_width: f32) -> f32 {
    (banner_width.max(0.) * 0.043).clamp(22., 28.)
}

fn effective_main_width(viewport_width: f32, frames: [Option<crate::workbench::Frame>; 2]) -> f32 {
    let mut main = viewport_width;
    for frame in frames.into_iter().flatten() {
        if !frame.overlay
            && matches!(
                frame.dock,
                Some(crate::workbench::Edge::Left | crate::workbench::Edge::Right)
            )
        {
            main -= frame.rect.width;
        }
    }
    main.max(320.)
}

fn empty_timeline_dot_color(row: &ui::SessionRow, palette: ShellPalette) -> u32 {
    if row.waiting {
        palette.warning_graphic
    } else if row.running {
        palette.accent_graphic
    } else {
        palette.tertiary_ink
    }
}

fn paint_mountains(window: &mut Window, bounds: Bounds<Pixels>, palette: ShellPalette) {
    let daylight = palette.daylight();
    let w = f32::from(bounds.size.width).max(1.);
    let h = f32::from(bounds.size.height).max(1.);
    let sx = w / 300.;
    let sy = h / 100.;
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let rect = |x: f32, y: f32, rw: f32, rh: f32, color: gpui::Hsla, window: &mut Window| {
        window.paint_quad(gpui::fill(
            Bounds::new(
                point(px(ox + x * sx), px(oy + y * sy)),
                size(px((rw * sx).max(1.)), px((rh * sy).max(1.))),
            ),
            color,
        ));
    };
    let haze = if daylight { 0xd0b8ff } else { 0xc6a2ff };
    for (rw, rh, alpha_v) in [
        (198., 132., 0.08),
        (162., 108., 0.10),
        (126., 84., 0.12),
        (90., 60., 0.14),
        (54., 36., 0.16),
    ] {
        let rx = 200. - rw / 2.;
        let ry = 55. - rh / 2.;
        window.paint_quad(gpui::quad(
            Bounds::new(
                point(px(ox + rx * sx), px(oy + ry * sy)),
                size(px(rw * sx), px(rh * sy)),
            ),
            px((rw.min(rh) * sx.min(sy) * 0.5).max(1.)),
            shell::alpha(haze, alpha_v),
            px(0.),
            gpui::transparent_black(),
            gpui::BorderStyle::Solid,
        ));
    }
    let star_color = if daylight { 0x6f7494 } else { 0xc7ceff };
    for i in 0..25_usize {
        let x = ((i * 31 + 12) % 285) as f32;
        let y = (3 + (i * i * 17) % 40) as f32;
        let opacity = if daylight {
            0.12 + (i % 4) as f32 * 0.06
        } else {
            0.25 + (i % 5) as f32 * 0.15
        };
        rect(x, y, 1.8, 1.8, shell::alpha(star_color, opacity), window);
    }
    let sun_color = if daylight { 0xf4b97c } else { 0xffd4a6 };
    let mut sun = gpui::PathBuilder::fill();
    sun.move_to(point(
        px(ox + SUN_POLYGON[0].0 * sx),
        px(oy + SUN_POLYGON[0].1 * sy),
    ));
    for &(x, y) in &SUN_POLYGON[1..] {
        sun.line_to(point(px(ox + x * sx), px(oy + y * sy)));
    }
    sun.close();
    if let Ok(path) = sun.build() {
        window.paint_path(path, rgb(sun_color));
    }
    let stripe_color = if daylight { 0xdca09a } else { 0xcc92a7 };
    for &(x, y, rw, rh) in &SUN_STRIPES {
        rect(x, y, rw, rh, rgb(stripe_color).into(), window);
    }
    rect(
        186.,
        51.,
        27.,
        4.,
        rgb(if daylight { 0xe6c1bc } else { 0xd59fb2 }).into(),
        window,
    );
    let cloud_color = if daylight { 0xb5aecf } else { 0x9c94c8 };
    for &(x, y, rw, rh) in &CLOUDS {
        rect(x, y, rw, rh, shell::alpha(cloud_color, 0.7), window);
    }
    for (dark, light, points) in &MOUNTAIN_LAYERS {
        let mut path = gpui::PathBuilder::fill();
        path.move_to(point(px(ox + points[0].0 * sx), px(oy + points[0].1 * sy)));
        for &(x, y) in &points[1..] {
            path.line_to(point(px(ox + x * sx), px(oy + y * sy)));
        }
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(if daylight { *light } else { *dark }));
        }
    }
    let tree_color = if daylight { 0x3b6267 } else { 0x102329 };
    for (i, &x) in PINE_TREES.iter().enumerate() {
        let scale = 1. + (i % 3) as f32 * 0.33;
        let base_y = if x > 212. { 83. - i as f32 * 1.4 } else { 98. };
        let trunk_w = 2. * scale;
        let crown_tiers: [(f32, f32, f32); 3] = [(-2., -19., 4.), (-4., -14., 8.), (-6., -9., 12.)];
        for (dx, dy, tw) in crown_tiers {
            rect(
                x + dx * scale,
                base_y + dy * scale,
                tw * scale,
                5. * scale,
                rgb(tree_color).into(),
                window,
            );
        }
        rect(
            x - trunk_w * 0.5,
            base_y - 4. * scale,
            trunk_w,
            9. * scale,
            rgb(tree_color).into(),
            window,
        );
    }
}

fn scenery_banner(
    summary: &EmptySummary,
    palette: ShellPalette,
    banner_width: f32,
    compact: bool,
) -> Stateful<Div> {
    let (start, end) = scenery_stops(palette);
    let tight = banner_width <= 500.;
    let min_h = if compact {
        94.
    } else if tight {
        103.
    } else {
        113.
    };
    let pad_x = if compact || tight { 15. } else { 22. };
    let pad_y = if compact {
        12.
    } else if tight {
        13.
    } else {
        16.
    };
    let mountain_w = scenery_mountain_width(banner_width);
    let left_frac = ((banner_width - mountain_w) / banner_width.max(1.)).clamp(0., 1.);
    let mid_frac = ((banner_width - mountain_w * 0.5) / banner_width.max(1.)).clamp(0., 1.);
    let fade_start = scenery_bg_at(palette, left_frac);
    let fade_end = scenery_bg_at(palette, mid_frac);
    let headline_size = scenery_headline_size(banner_width);
    let eyebrow_color = match summary.tone {
        shell::Tone::Waiting => palette.warning_ink,
        shell::Tone::Running => palette.accent_graphic,
        shell::Tone::Idle => palette.accent_graphic,
    };
    div()
        .id("empty-scenery")
        .scene_probe("empty-scenery")
        .relative()
        .overflow_hidden()
        .rounded(px(15.))
        .min_h(px(min_h))
        .w_full()
        .flex()
        .items_center()
        .px(px(pad_x))
        .py(px(pad_y))
        .border_1()
        .border_color(if palette.daylight() {
            rgb(palette.divider).into()
        } else {
            shell::alpha(0xb7e2fa, 0.14)
        })
        .bg(gpui::linear_gradient(
            102.,
            gpui::linear_color_stop(rgb(start), 0.05),
            gpui::linear_color_stop(rgb(end), 1.),
        ))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .when(banner_width <= 390., |art| art.w(gpui::relative(0.53)))
                .when(banner_width > 390., |art| {
                    art.w(gpui::relative(0.62)).max_w(px(400.))
                })
                .child(
                    drawing(
                        |_, _, _| (),
                        move |bounds, (), window, _| paint_mountains(window, bounds, palette),
                    )
                    .size_full(),
                )
                .child(div().absolute().inset_0().bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(rgb(fade_start), 0.),
                    gpui::linear_color_stop(shell::alpha(fade_end, 0.), 0.50),
                ))),
        )
        .child(
            column()
                .relative()
                .gap(px(5.))
                .max_w(gpui::relative(0.72))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(eyebrow_color))
                        .child(icon(Icon::Activity, 13., eyebrow_color))
                        .child(summary.eyebrow),
                )
                .child(
                    div()
                        .font_family(crate::fonts::SANS_FAMILY)
                        .text_size(px(headline_size))
                        .line_height(px(headline_size + 6.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(summary.headline.clone()),
                )
                .child(
                    div()
                        .font_family(crate::fonts::SANS_FAMILY)
                        .text_size(px(if banner_width <= 390. || compact {
                            12.
                        } else {
                            13.
                        }))
                        .text_color(rgb(palette.secondary_ink))
                        .child(summary.detail.clone()),
                ),
        )
}

fn card_shell(palette: ShellPalette) -> Div {
    column()
        .min_w_0()
        .p(px(18.))
        .gap(px(12.))
        .rounded(px(20.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(if palette.daylight() {
            rgb(palette.sheet).into()
        } else {
            shell::alpha(0x15161e, 0.97)
        })
}

fn board_card(title: &'static str, palette: ShellPalette) -> Div {
    card_shell(palette).child(
        div()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(palette.ink))
            .child(title),
    )
}

impl Desktop {
    pub(in crate::gpui_host) fn empty_atelier_workspace(
        &mut self,
        state: &State,
        palette: ShellPalette,
        focused: bool,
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
                .map_or_else(|| shell::basename(path), |dir| view::safe_text(&dir.name))
        });
        let mut layout = self.workbench.state.layout.clone();
        layout.sessions.open = self.reading.left && !self.atelier_switcher;
        layout.companion.open =
            self.companion.state.open || (self.companion.reading && !state.project_panel);
        let main_width = effective_main_width(
            width,
            layout.frames(crate::workbench::Size {
                width,
                height: 900.,
            }),
        );
        let view_mode = self.atelier_view;
        let main_scroll = self.empty_workspace_body(
            state,
            palette,
            main_width,
            selected.as_deref().unwrap_or("New session"),
        );

        let suggestions =
            div()
                .id("landing-starters")
                .role(Role::Group)
                .aria_label("Starting points")
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .on_key_down(shell::roving)
                .children(shell::STARTERS.iter().enumerate().map(
                    |(index, (text, title, _detail))| {
                        let tx = self.sender.clone();
                        let chip = gpui_view::action_button_with_body(
                            format!("landing-suggestion-{index}"),
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.secondary_ink))
                                .child(*title),
                            format!("Use the draft: {text}"),
                            None,
                            Rc::new(move || {
                                let _ = tx.try_send(Action::Prefill(text));
                            }),
                        )
                        .flex_none()
                        .h(px(32.))
                        .px(px(13.))
                        .py_0()
                        .rounded(px(20.))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .bg(rgb(palette.sheet))
                        .hover(move |style| {
                            style
                                .border_color(rgb(palette.accent_line))
                                .text_color(rgb(palette.current_ink))
                                .bg(rgb(palette.current))
                        })
                        .focus_visible(move |style| style.shadow(shell::glow(palette)));
                        motion::enter_nth(chip, format!("landing-starter-in-{index}"), index)
                    },
                ));

        let picker_row = self.empty_workspace_picker(
            connected,
            directories,
            selected.as_deref(),
            read.map(Vec::len),
            palette,
        );
        let hint = match &selected {
            Some(name) => format!("Sending to {name}. Your draft stays here."),
            None => {
                "No workspace chosen: this chat uses the server default. Your draft stays here."
                    .to_owned()
            }
        };

        let bottom_dock = div()
            .flex_none()
            .w_full()
            .pt(px(6.))
            .pb(px(14.))
            .bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(shell::alpha(palette.canvas, 0.), 0.),
                gpui::linear_color_stop(rgb(palette.canvas), 0.24),
            ))
            .child(
                column()
                    .w(gpui::relative(0.91))
                    .max_w(px(850.))
                    .mx_auto()
                    .gap(px(8.))
                    .child(suggestions)
                    .child(picker_row)
                    .child(self.composer(palette, focused, anchor, false))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("{} {hint}", shell::greeting(shell::local_hour()))),
                    ),
            );

        div()
            .id(empty_view_id(view_mode))
            .scene_probe(empty_view_id(view_mode))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(dotted_desk(palette))
            .child(
                div()
                    .id("landing-scroll")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(main_scroll),
            )
            .child(bottom_dock)
            .into_any_element()
    }

    pub(super) fn empty_workspace_body(
        &self,
        state: &State,
        palette: ShellPalette,
        main_width: f32,
        workspace_title: &str,
    ) -> Stateful<Div> {
        let compact = main_width < TWO_COL_MIN;
        let dock_width = (main_width * 0.91).min(850.);
        let summary = empty_summary(state);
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
        let now = shell::now_ms();
        let view_mode = self.atelier_view;

        match view_mode {
            View::Focus => self.empty_focus_body(
                &summary,
                &rows,
                revision,
                now,
                palette,
                FocusLayout {
                    banner_width: dock_width,
                    compact,
                },
            ),
            View::Canvas => self.empty_board_body(
                workspace_title,
                &summary,
                &rows,
                revision,
                now,
                palette,
                compact,
            ),
            View::Timeline => self.empty_timeline_body(
                workspace_title,
                state,
                &summary,
                &rows,
                revision,
                now,
                view::displayable(&state.chat.directories, &state.connection).map(Vec::len),
                palette,
                compact,
            ),
        }
    }

    fn empty_workspace_picker(
        &self,
        connected: bool,
        directories: &[ui::Directory],
        selected: Option<&str>,
        count: Option<usize>,
        palette: ShellPalette,
    ) -> Div {
        let picker = if connected {
            let tx = self.sender.clone();
            gpui_view::action_button_with_body(
                "landing-workspace".into(),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(Icon::Folder, 14., palette.secondary_ink))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.ink))
                            .child(selected.unwrap_or("Choose repository").to_owned()),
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
            .hover(move |style| shell::raise(style, palette))
            .focus_visible(move |style| style.shadow(shell::glow(palette)))
            .into_any_element()
        } else {
            gpui_view::disabled_button(
                "landing-workspace".into(),
                "Connect to choose a repository",
                "Choose the workspace for this chat".into(),
            )
            .into_any_element()
        };

        let refresh = self
            .icon_button(
                "landing-refresh",
                "Refresh workspaces",
                Icon::Refresh,
                palette,
                Action::Intent(Intent::Refresh),
            )
            .size(px(28.));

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
            .shadow(shell::raised(palette))
            .on_key_down(shell::roving);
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
                            shell::mono()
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
                .hover(move |style| shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(shell::glow(palette))),
            );
        }
        options = options
            .child({
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    "landing-directory-default".into(),
                    div().child("Server default"),
                    "Use the server default workspace".into(),
                    Some(self.draft.directory.is_none()),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Directory(None));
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
                .hover(move |style| shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(shell::glow(palette)))
            })
            .child({
                let tx = self.sender.clone();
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
                .rounded(px(6.))
                .text_size(px(13.))
                .hover(move |style| shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(shell::glow(palette)))
            })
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
                .rounded(px(6.))
                .text_size(px(13.))
                .hover(move |style| shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(shell::glow(palette)))
            });

        column()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(picker)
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
                    }),
            )
            .when(self.picker_open && connected, |col| col.child(options))
    }

    fn empty_session_rows(
        &self,
        rows: &[&ui::SessionRow],
        revision: Option<u64>,
        now: u64,
        palette: ShellPalette,
        probe_id: &'static str,
        compact: bool,
    ) -> AnyElement {
        if rows.is_empty() {
            return div()
                .id(probe_id)
                .scene_probe(probe_id)
                .px_3()
                .py_3()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome))
                .text_size(px(13.))
                .text_color(rgb(palette.tertiary_ink))
                .child(
                    "No active subagents, shells, or sessions yet. Send a message below to begin.",
                )
                .into_any_element();
        }
        let visible_count = rows.len().min(RECENT_LIMIT);
        let tile_size = if compact { 34. } else { 36. };
        let items = rows
            .iter()
            .take(visible_count)
            .enumerate()
            .map(|(index, row)| {
                let title = view::safe_text(&row.title);
                let place = row
                    .directory
                    .as_deref()
                    .map(shell::basename)
                    .unwrap_or_default();
                let tone = if row.waiting {
                    shell::Tone::Waiting
                } else if row.running {
                    shell::Tone::Running
                } else {
                    shell::Tone::Idle
                };
                let (icon_tint, dot_color) = match tone {
                    shell::Tone::Running => (palette.accent_graphic, palette.success_graphic),
                    shell::Tone::Waiting => (palette.warning_graphic, palette.warning_graphic),
                    shell::Tone::Idle => (palette.secondary_ink, palette.tertiary_ink),
                };
                let avatar = div()
                    .relative()
                    .flex_none()
                    .size(px(tile_size))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(shell::alpha(icon_tint, 0.22))
                    .bg(shell::alpha(icon_tint, 0.10))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Chat, if compact { 16. } else { 18. }, icon_tint))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(10.))
                            .rounded_full()
                            .border_2()
                            .border_color(rgb(palette.chrome))
                            .bg(rgb(dot_color)),
                    );
                let meta = [Some(place), shell::relative_time(now, row.activity)]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let line = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(if compact { 52. } else { 63. }))
                    .px_3()
                    .py(px(if compact { 6. } else { 9. }))
                    .when(index + 1 < visible_count, |row_el| {
                        row_el.border_b_1().border_color(rgb(palette.divider))
                    })
                    .child(avatar)
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(if compact { 14. } else { 15. }))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child(title.clone()),
                            )
                            .when(!meta.is_empty(), |col| {
                                col.child(
                                    div()
                                        .truncate()
                                        .font_family(crate::fonts::MONO_FAMILY)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.tertiary_ink))
                                        .child(meta),
                                )
                            }),
                    )
                    .when(!matches!(tone, shell::Tone::Idle), |line| {
                        line.child(shell::state_label(view::session_status(row), tone, palette))
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(15.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child("›"),
                    );
                match revision {
                    Some(rev) => {
                        let tx = self.sender.clone();
                        let session_id = row.id.clone();
                        let open = move || {
                            let _ = tx.try_send(Action::Intent(Intent::SelectSession {
                                revision: rev,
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
                            .hover(move |style| shell::raise(style, palette))
                            .focus_visible(move |style| style.shadow(shell::glow(palette)))
                            .on_key_down(move |event, _, cx| {
                                if event.keystroke.key == "enter" || event.keystroke.key == "space"
                                {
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
        div()
            .id(probe_id)
            .scene_probe(probe_id)
            .role(Role::Group)
            .aria_label("Recent Sessions")
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_key_down(shell::roving)
            .children(items)
            .into_any_element()
    }

    fn empty_focus_body(
        &self,
        summary: &EmptySummary,
        rows: &[&ui::SessionRow],
        revision: Option<u64>,
        now: u64,
        palette: ShellPalette,
        layout: FocusLayout,
    ) -> Stateful<Div> {
        let FocusLayout {
            banner_width,
            compact,
        } = layout;
        let heading_row = div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(8.))
            .child(
                div()
                    .font_family(crate::fonts::MONO_FAMILY)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(palette.tertiary_ink))
                    .child(if rows.is_empty() {
                        "WORKSPACE STATUS"
                    } else {
                        "RECENT SESSIONS"
                    }),
            )
            .child(
                div()
                    .font_family(crate::fonts::MONO_FAMILY)
                    .text_size(px(11.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(if rows.is_empty() { "IDLE" } else { "UPDATED" }),
            );

        let quick_links = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(shell::text_action(
                self.button(
                    "empty-focus-team",
                    "View team",
                    None,
                    Action::OpsNav(shell::OpsNavTarget::Team),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet)),
                palette,
            ))
            .child(shell::text_action(
                self.button(
                    "empty-focus-projects",
                    "View projects",
                    None,
                    Action::OpsNav(shell::OpsNavTarget::Projects),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet)),
                palette,
            ))
            .child(shell::text_action(
                self.button(
                    "empty-focus-settings",
                    "Settings",
                    None,
                    Action::Intent(Intent::Show(Page::Settings)),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet)),
                palette,
            ));

        column()
            .id("landing")
            .scene_probe("landing")
            .w_full()
            .pt(px(if compact { 16. } else { 30. }))
            .pb(px(24.))
            .child(
                column()
                    .w(gpui::relative(0.91))
                    .max_w(px(850.))
                    .mx_auto()
                    .gap(px(14.))
                    .child(scenery_banner(summary, palette, banner_width, compact))
                    .child(heading_row)
                    .child(self.empty_session_rows(
                        rows,
                        revision,
                        now,
                        palette,
                        "landing-recent",
                        compact,
                    ))
                    .child(quick_links),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn empty_board_body(
        &self,
        workspace_title: &str,
        summary: &EmptySummary,
        rows: &[&ui::SessionRow],
        revision: Option<u64>,
        now: u64,
        palette: ShellPalette,
        compact: bool,
    ) -> Stateful<Div> {
        let board_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px(px(if compact { 12. } else { 28. }))
            .pt(px(if compact { 14. } else { 24. }))
            .pb(px(8.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(workspace_title.to_owned()),
            )
            .child(shell::text_action(
                self.button(
                    "empty-board-sessions",
                    "Sessions",
                    None,
                    Action::Intent(Intent::Show(Page::Sessions)),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet)),
                palette,
            ));

        let conversation = board_card("Conversation", palette)
            .when(!compact, |c| c.flex_1().min_w(px(190.)))
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("No conversation yet. Send a message below to start this session."),
            );

        let result = board_card("Working result", palette)
            .when(!compact, |c| {
                c.flex_grow(1.).flex_basis(px(0.)).min_w(px(280.))
            })
            .child(scenery_banner(summary, palette, 340., true))
            .child(self.empty_session_rows(rows, revision, now, palette, "landing-recent", true));

        let saved = board_card("Saved", palette)
            .when(!compact, |c| c.flex_1().min_w(px(185.)))
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(if rows.is_empty() {
                        "Saved artifacts, diffs, and pinned views appear here."
                    } else {
                        "Open Projects or Sessions to revisit saved work."
                    }),
            )
            .child(shell::text_action(
                self.button(
                    "empty-board-projects",
                    "Open Projects",
                    None,
                    Action::OpsNav(shell::OpsNavTarget::Projects),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome)),
                palette,
            ));

        let grid = if compact {
            column()
                .w_full()
                .px(px(12.))
                .pb(px(24.))
                .gap(px(14.))
                .child(result)
                .child(conversation)
                .child(saved)
        } else {
            div()
                .flex()
                .items_start()
                .w_full()
                .px(px(28.))
                .pb(px(24.))
                .gap(px(18.))
                .child(conversation)
                .child(result)
                .child(saved)
        };

        column()
            .id("landing")
            .scene_probe("landing")
            .w_full()
            .max_w(px(1260.))
            .mx_auto()
            .child(board_bar)
            .child(grid)
    }

    #[allow(clippy::too_many_arguments)]
    fn empty_timeline_body(
        &self,
        workspace_title: &str,
        state: &State,
        summary: &EmptySummary,
        rows: &[&ui::SessionRow],
        revision: Option<u64>,
        now: u64,
        repo_count: Option<usize>,
        palette: ShellPalette,
        compact: bool,
    ) -> Stateful<Div> {
        let mut rail = column()
            .id("empty-timeline-rail")
            .role(Role::Group)
            .aria_label("Timeline events")
            .gap(px(8.))
            .when(!rows.is_empty() && revision.is_some(), |rail| {
                rail.on_key_down(shell::roving)
            })
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child("Timeline"),
            );

        if rows.is_empty() {
            rail = rail.child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_2()
                    .py_2()
                    .child(
                        div()
                            .mt(px(5.))
                            .flex_none()
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(palette.accent_graphic)),
                    )
                    .child(
                        column()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child("Waiting for the first event"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(
                                        "Prompts, tool calls, and revisions appear here in order.",
                                    ),
                            ),
                    ),
            );
        } else {
            for row in rows.iter().take(6) {
                let title = view::safe_text(&row.title);
                let stamp =
                    shell::relative_time(now, row.activity).unwrap_or_else(|| "Recorded".into());
                let event_body = div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .w_full()
                    .child(
                        div()
                            .mt(px(6.))
                            .flex_none()
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(empty_timeline_dot_color(row, palette))),
                    )
                    .child(
                        column()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .font_family(crate::fonts::MONO_FAMILY)
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(stamp),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child(title.clone()),
                            ),
                    );
                if let Some(rev) = revision {
                    let tx = self.sender.clone();
                    let session_id = row.id.clone();
                    rail = rail.child(
                        gpui_view::action_button_with_body(
                            format!("empty-timeline-event-{}", row.id),
                            event_body,
                            format!("Open {title} in Focus"),
                            None,
                            Rc::new(move || {
                                let _ = tx.try_send(Action::Intent(Intent::SelectSession {
                                    revision: rev,
                                    session_id: session_id.clone(),
                                }));
                            }),
                        )
                        .w_full()
                        .justify_start()
                        .px_2()
                        .py_2()
                        .rounded(px(8.))
                        .hover(move |style| shell::raise(style, palette))
                        .focus_visible(move |style| style.shadow(shell::glow(palette))),
                    );
                } else {
                    rail = rail.child(event_body.px_2().py_2().opacity(0.6));
                }
            }
        }

        let detail_head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(workspace_title.to_owned()),
            )
            .child(shell::text_action(
                self.button(
                    "empty-timeline-open-focus",
                    "Open in Focus",
                    None,
                    Action::AtelierView(View::Focus),
                )
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome)),
                palette,
            ));

        let fact = |label: &'static str, value: String| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .py(px(8.))
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(label),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(12.))
                        .text_color(rgb(palette.ink))
                        .child(value),
                )
        };

        let detail = card_shell(palette)
            .flex_1()
            .child(detail_head)
            .child(scenery_banner(summary, palette, 520., true))
            .child(fact(
                "Connection",
                view::connection_status(&state.connection),
            ))
            .child(fact(
                "Repositories",
                repo_count.map_or_else(|| "Not loaded".into(), |count| count.to_string()),
            ))
            .child(fact("Sessions", rows.len().to_string()));

        let content = if compact {
            column().w_full().gap(px(18.)).child(rail).child(detail)
        } else {
            div()
                .flex()
                .items_start()
                .w_full()
                .gap(px(30.))
                .child(rail.flex_none().w(px(280.)))
                .child(detail)
        };

        column()
            .id("landing")
            .scene_probe("landing")
            .w_full()
            .max_w(px(1220.))
            .mx_auto()
            .px(px(if compact { 12. } else { 28. }))
            .pt(px(if compact { 16. } else { 32. }))
            .pb(px(24.))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::shell_palette;

    fn ready_state() -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 42,
        };
        state
    }

    #[test]
    fn empty_view_ids_distinguish_focus_board_and_timeline() {
        assert_eq!(empty_view_id(View::Focus), "empty-focus-view");
        assert_eq!(empty_view_id(View::Canvas), "empty-board-view");
        assert_eq!(empty_view_id(View::Timeline), "empty-timeline-view");
    }

    #[test]
    fn empty_summary_reports_disconnected_without_fake_tasks() {
        let summary = empty_summary(&State::default());
        assert_eq!(summary.eyebrow, "DISCONNECTED");
        assert_eq!(summary.headline, "Connect to start");
        assert!(!summary.detail.to_lowercase().contains("simulated"));
        assert_eq!(summary.tone, shell::Tone::Waiting);
    }

    #[test]
    fn empty_summary_on_true_empty_account_shows_no_active_tasks() {
        let mut state = ready_state();
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::SessionPage {
                items: Vec::new(),
                next: None,
            },
        });
        let summary = empty_summary(&state);
        assert_eq!(summary.eyebrow, "WORKSPACE IDLE");
        assert_eq!(summary.headline, "No active tasks");
        assert_eq!(summary.detail, "No sessions yet");
        assert!(!summary.detail.to_lowercase().contains("simulated"));
        assert_eq!(summary.tone, shell::Tone::Idle);
    }

    #[test]
    fn empty_summary_reflects_only_real_running_sessions_and_repos() {
        let mut state = ready_state();
        state.chat.directories = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: vec![ui::Directory {
                path: "/tmp/repo".into(),
                name: "repo".into(),
            }],
        });
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::SessionPage {
                items: vec![ui::SessionRow {
                    id: "ses_1".into(),
                    title: "Build".into(),
                    directory: Some("/tmp/repo".into()),
                    parent_id: None,
                    origin: None,
                    activity: 1_765_526_400_000,
                    archived: false,
                    removed: false,
                    pinned: false,
                    ordinary: true,
                    status_known: true,
                    running: true,
                    waiting: false,
                }],
                next: None,
            },
        });
        let summary = empty_summary(&state);
        assert_eq!(summary.eyebrow, "RUNNING NOW");
        assert_eq!(summary.headline, "1 active session");
        assert_eq!(summary.detail, "1 repository · 1 session");
        assert_eq!(summary.tone, shell::Tone::Running);
    }

    #[test]
    fn scenery_gradient_differs_between_dark_and_light_themes() {
        let dark = scenery_stops(shell_palette("dark", true));
        let light = scenery_stops(shell_palette("light", false));
        assert_ne!(dark, light);
        assert_eq!(dark, (0x182128, 0x272644));
    }

    #[test]
    fn scenery_mountain_width_matches_v3_cap_and_narrow_ratio() {
        assert_eq!(scenery_mountain_width(850.), 400.);
        assert_eq!(scenery_mountain_width(802.), 400.);
        assert_eq!(scenery_mountain_width(600.), 372.);
        assert!((scenery_mountain_width(390.) - 206.7).abs() < 0.01);
        assert!((scenery_mountain_width(320.) - 169.6).abs() < 0.01);
    }

    #[test]
    fn scenery_headline_size_clamps_between_22_and_28() {
        assert_eq!(scenery_headline_size(320.), 22.);
        assert_eq!(scenery_headline_size(500.), 22.);
        assert!((scenery_headline_size(600.) - 25.8).abs() < 0.01);
        assert_eq!(scenery_headline_size(850.), 28.);
    }

    #[test]
    fn scenery_bg_at_matches_endpoints_and_interpolates_midpoints() {
        let dark = shell_palette("dark", true);
        assert_eq!(scenery_bg_at(dark, 0.0), 0x182128);
        assert_eq!(scenery_bg_at(dark, 0.05), 0x182128);
        assert_eq!(scenery_bg_at(dark, 1.0), 0x272644);
        let mid = scenery_bg_at(dark, 0.53);
        assert_ne!(mid, 0x182128);
        assert_ne!(mid, 0x272644);
        let b_mid = mid & 0xff;
        assert!(b_mid > (0x182128 & 0xff) && b_mid < (0x272644 & 0xff));
    }

    #[test]
    fn sun_polygon_and_strokes_match_v3_svg_geometry() {
        let min_x = SUN_POLYGON
            .iter()
            .map(|p| p.0)
            .fold(f32::INFINITY, f32::min);
        let max_x = SUN_POLYGON
            .iter()
            .map(|p| p.0)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = SUN_POLYGON
            .iter()
            .map(|p| p.1)
            .fold(f32::INFINITY, f32::min);
        let max_y = SUN_POLYGON
            .iter()
            .map(|p| p.1)
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!((min_x, max_x, min_y, max_y), (181., 217., 22., 51.));
        assert_eq!(SUN_STRIPES[0], (181., 38., 37., 2.));
        assert_eq!(SUN_STRIPES[1], (179., 43., 40., 2.));
        assert_eq!(SUN_STRIPES[2], (181., 48., 34., 2.));
        assert_eq!(CLOUDS[4], (229., 31., 33., 2.));
        assert_eq!(CLOUDS[5], (237., 28., 12., 2.));
    }

    #[test]
    fn effective_main_width_subtracts_docked_non_overlay_panels() {
        let frame = |dock, width, overlay| {
            Some(crate::workbench::Frame {
                rect: crate::workbench::Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height: 900.,
                },
                dock: Some(dock),
                overlay,
                collapsed: false,
                expanded: false,
            })
        };
        assert_eq!(
            effective_main_width(
                1363.,
                [None, frame(crate::workbench::Edge::Right, 358., false),],
            ),
            1005.
        );
        assert_eq!(
            effective_main_width(
                740.,
                [None, frame(crate::workbench::Edge::Right, 358., true),],
            ),
            740.
        );
        assert_eq!(effective_main_width(300., [None, None]), 320.);
    }

    #[test]
    fn empty_timeline_dot_color_distinguishes_waiting_running_and_idle() {
        let palette = shell_palette("dark", true);
        let row = |running, waiting| ui::SessionRow {
            id: "ses".into(),
            title: "T".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting,
        };
        assert_eq!(
            empty_timeline_dot_color(&row(false, true), palette),
            palette.warning_graphic
        );
        assert_eq!(
            empty_timeline_dot_color(&row(true, false), palette),
            palette.accent_graphic
        );
        assert_eq!(
            empty_timeline_dot_color(&row(false, false), palette),
            palette.tertiary_ink
        );
    }
}
