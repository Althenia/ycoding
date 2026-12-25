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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RunningOwnerKind {
    Subagent,
    Shell,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RunningOwnerRow {
    kind: RunningOwnerKind,
    id: String,
    name: String,
    task: Option<String>,
    owner: Option<String>,
    elapsed: Option<String>,
    status: String,
}

struct FocusLayout {
    banner_width: f32,
    compact: bool,
}

fn live_elapsed(now: u64, started_ms: u64) -> Option<String> {
    const EPOCH_FLOOR: u64 = 1_000_000_000_000;
    if started_ms < EPOCH_FLOOR || started_ms > now {
        return None;
    }
    let total_secs = (now - started_ms) / 1000;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    Some(if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    })
}

fn running_owners(state: &State, now: u64) -> Vec<RunningOwnerRow> {
    let mut out = Vec::new();
    let team = view::displayable(&state.team, &state.connection);
    let master_title = state
        .chat
        .session
        .as_ref()
        .map(|session| session.title.as_str());
    if let Some(team) = team {
        for child in &team.children {
            if !crate::team::is_child_active(&child.status) {
                continue;
            }
            let agent = child
                .agent
                .as_deref()
                .filter(|agent| !agent.trim().is_empty())
                .map(view::safe_text);
            let title = (!child.title.trim().is_empty()).then(|| view::safe_text(&child.title));
            let (name, task) = match (agent, title) {
                (Some(agent), title) => (agent, title),
                (None, Some(title)) => (title, None),
                (None, None) => ("Subagent".into(), None),
            };
            let owner = child
                .progress
                .as_deref()
                .or(child.question.as_deref())
                .or(child.model.as_deref())
                .filter(|text| !text.trim().is_empty())
                .map(view::safe_text);
            let elapsed = child
                .created
                .or(child.updated)
                .and_then(|ts| live_elapsed(now, ts));
            out.push(RunningOwnerRow {
                kind: RunningOwnerKind::Subagent,
                id: child.session_id.clone(),
                name,
                task,
                owner,
                elapsed,
                status: child.status.clone(),
            });
        }
    }
    if let Some(records) = view::displayable(&state.team_shell_records, &state.connection) {
        for record in records {
            if !crate::team::is_shell_running(&record.status) {
                continue;
            }
            let name = if !record.command.trim().is_empty() {
                view::safe_text(&record.command)
            } else {
                record.id.clone()
            };
            let task = record
                .cwd
                .as_deref()
                .filter(|cwd| !cwd.trim().is_empty())
                .map(shell::basename);
            let owner = record
                .owner_title
                .as_deref()
                .or(record.owner_agent.as_deref())
                .filter(|owner| !owner.trim().is_empty())
                .map(view::safe_text)
                .or_else(|| {
                    team.map(|team| {
                        view::safe_text(&crate::team::shell_owner_label(
                            team,
                            master_title,
                            &record.owner_id,
                        ))
                    })
                });
            let elapsed = (record.started_at.is_finite() && record.started_at > 0.)
                .then(|| live_elapsed(now, record.started_at as u64))
                .flatten();
            out.push(RunningOwnerRow {
                kind: RunningOwnerKind::Shell,
                id: record.id.clone(),
                name,
                task,
                owner,
                elapsed,
                status: record.status.clone(),
            });
        }
    }
    if let Some(team) = team {
        for sh in &team.shells {
            if !crate::team::is_shell_running(&sh.status)
                || out
                    .iter()
                    .any(|row| row.kind == RunningOwnerKind::Shell && row.id == sh.id)
            {
                continue;
            }
            let task = (!sh.directory.trim().is_empty()).then(|| shell::basename(&sh.directory));
            let owner = Some(view::safe_text(&crate::team::shell_owner_label(
                team,
                master_title,
                &sh.owner_session_id,
            )));
            out.push(RunningOwnerRow {
                kind: RunningOwnerKind::Shell,
                id: sh.id.clone(),
                name: sh.id.clone(),
                task,
                owner,
                elapsed: None,
                status: sh.status.clone(),
            });
        }
    }
    out
}

fn scenery_aria_label(summary: &EmptySummary) -> String {
    format!(
        "{}: {}. {}",
        summary.eyebrow, summary.headline, summary.detail
    )
}

fn owner_row_aria_label(row: &RunningOwnerRow) -> String {
    let kind = match row.kind {
        RunningOwnerKind::Subagent => "subagent",
        RunningOwnerKind::Shell => "shell",
    };
    let mut parts = vec![format!("Inspect {kind} {}", row.name)];
    if let Some(owner) = row.owner.as_deref().filter(|o| !o.is_empty()) {
        parts.push(format!("owner {owner}"));
    }
    if let Some(elapsed) = row.elapsed.as_deref() {
        parts.push(format!("elapsed {elapsed}"));
    } else if !row.status.is_empty() {
        parts.push(row.status.clone());
    }
    parts.join(", ")
}

fn can_prefill_draft(draft_text: &str) -> bool {
    draft_text.is_empty()
}

fn chip_aria_label(title: &str, text: &str, can_prefill: bool) -> String {
    if can_prefill {
        format!("Fill composer with: {text}")
    } else {
        format!("{title} (composer already has a draft; will not overwrite)")
    }
}

fn contextual_chips(state: &State) -> Vec<(&'static str, &'static str)> {
    if state.chat.session.is_none() {
        return shell::STARTERS
            .iter()
            .map(|(text, title, _)| (*text, *title))
            .collect();
    }
    let has_running_owners = !running_owners(state, 0).is_empty();
    if has_running_owners {
        vec![
            ("Summarize active subagents and shells", "Active tasks"),
            ("Review working tree changes", "Review diff"),
            ("Explain this workspace architecture", "Explain workspace"),
            ("Run the failing test and diagnose", "Fix a test"),
        ]
    } else {
        vec![
            ("Review working tree changes", "Review diff"),
            ("Explain this workspace architecture", "Explain workspace"),
            ("Run the failing test and diagnose", "Fix a test"),
            ("Plan the next implementation step", "Plan next step"),
        ]
    }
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
    let older_unlisted = view::displayable(&state.sessions, &state.connection)
        .is_some_and(|page| page.next.is_some());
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
        Some(0) if older_unlisted => {}
        Some(0) => parts.push("No sessions yet".into()),
        Some(1) => parts.push("1 session".into()),
        Some(count) => parts.push(format!("{count} sessions")),
        None => {}
    }
    let owners = running_owners(state, 0);
    let running_subagents = owners
        .iter()
        .filter(|row| row.kind == RunningOwnerKind::Subagent)
        .count();
    let running_shells = owners
        .iter()
        .filter(|row| row.kind == RunningOwnerKind::Shell)
        .count();
    if running_subagents > 0 {
        parts.push(format!(
            "{running_subagents} {}",
            if running_subagents == 1 {
                "subagent"
            } else {
                "subagents"
            }
        ));
    }
    let shells_partial =
        view::displayable(&state.team, &state.connection).is_some_and(|team| team.shells_partial);
    if running_shells > 0 {
        parts.push(format!(
            "{} {}",
            crate::team::count_label(running_shells, shells_partial),
            if running_shells == 1 && !shells_partial {
                "shell"
            } else {
                "shells"
            }
        ));
    }
    let detail = if parts.is_empty() {
        "Connected workspace".into()
    } else {
        parts.join(" · ")
    };
    let active_owners = running_subagents + running_shells;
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
    } else if active_owners > 0 {
        EmptySummary {
            eyebrow: "RUNNING NOW",
            headline: if active_owners == 1 && !shells_partial {
                "1 active task".into()
            } else {
                format!(
                    "{} active tasks",
                    crate::team::count_label(active_owners, shells_partial)
                )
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

const SCENERY_WIDTH: f32 = 300.;
const SCENERY_HEIGHT: f32 = 100.;
const SCENERY_SUN_X: f32 = 200.;

fn scenery_fit(width: f32, height: f32) -> (f32, f32, f32) {
    let scale = (width / SCENERY_WIDTH).max(height / SCENERY_HEIGHT);
    let shown = width / scale;
    let left = (SCENERY_SUN_X - shown / 2.)
        .min(SCENERY_WIDTH - shown)
        .max(0.);
    (scale, -left * scale, height - SCENERY_HEIGHT * scale)
}

pub(crate) fn paint_mountains(window: &mut Window, bounds: Bounds<Pixels>, palette: ShellPalette) {
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
        paint_scenery(window, bounds, palette)
    });
}

fn paint_scenery(window: &mut Window, bounds: Bounds<Pixels>, palette: ShellPalette) {
    let daylight = palette.daylight();
    let w = f32::from(bounds.size.width).max(1.);
    let h = f32::from(bounds.size.height).max(1.);
    let (scale, left, top) = scenery_fit(w, h);
    let (sx, sy) = (scale, scale);
    let ox = f32::from(bounds.origin.x) + left;
    let oy = f32::from(bounds.origin.y) + top;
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

pub(in crate::gpui_host) fn scenery_frame<T: Styled + ParentElement>(
    frame: T,
    banner_width: f32,
    palette: ShellPalette,
) -> T {
    let (start, end) = scenery_stops(palette);
    let mountain_w = scenery_mountain_width(banner_width);
    let left_frac = ((banner_width - mountain_w) / banner_width.max(1.)).clamp(0., 1.);
    let mid_frac = ((banner_width - mountain_w * 0.5) / banner_width.max(1.)).clamp(0., 1.);
    let fade_start = scenery_bg_at(palette, left_frac);
    let fade_end = scenery_bg_at(palette, mid_frac);
    frame
        .relative()
        .overflow_hidden()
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
                .scene_probe("scenery-art")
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
}

pub(in crate::gpui_host) fn scenery_banner(
    summary: &EmptySummary,
    palette: ShellPalette,
    banner_width: f32,
    compact: bool,
) -> Stateful<Div> {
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
    let headline_size = scenery_headline_size(banner_width);
    let eyebrow_color = match summary.tone {
        shell::Tone::Waiting => palette.warning_ink,
        shell::Tone::Running => palette.accent_graphic,
        shell::Tone::Idle => palette.accent_graphic,
    };
    let banner = div()
        .id("empty-scenery")
        .scene_probe("empty-scenery")
        .role(Role::Group)
        .aria_label(scenery_aria_label(summary));
    scenery_frame(banner, banner_width, palette)
        .rounded(px(15.))
        .min_h(px(min_h))
        .w_full()
        .flex()
        .items_center()
        .px(px(pad_x))
        .py(px(pad_y))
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

        let suggestions = self.contextual_chips_row(state, palette, true);

        let picker_row = self.empty_workspace_picker(
            connected,
            directories,
            selected.as_deref(),
            read.map(Vec::len),
            palette,
        );
        let hint = format!(
            "{}. Your draft stays here.",
            chat_folder(selected.as_deref())
        );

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
                state,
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
            landing_picker(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(Icon::Folder, 14., palette.secondary_ink))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.ink))
                            .child(
                                selected
                                    .map_or_else(|| "Choose repository".to_owned(), folder_tail),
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
                selected,
                self.picker_open,
                Rc::new(move || {
                    let _ = tx.try_send(Action::Picker);
                }),
            )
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
                picker_name(selected),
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
                        let elapsed = row
                            .running
                            .then(|| live_elapsed(now, row.activity))
                            .flatten();
                        line.when_some(elapsed, |line, elapsed| {
                            line.child(
                                div()
                                    .flex_none()
                                    .font_family(crate::fonts::MONO_FAMILY)
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(elapsed),
                            )
                        })
                        .child(shell::state_label(
                            view::session_status(row),
                            tone,
                            palette,
                        ))
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(15.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child("›"),
                    );
                let row_aria = if row.running {
                    match live_elapsed(now, row.activity) {
                        Some(elapsed) => {
                            format!("Open Session {title}, running, elapsed {elapsed}")
                        }
                        None => format!("Open Session {title}, running"),
                    }
                } else {
                    format!("Open Session {title}")
                };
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
                            .aria_label(row_aria)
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

    fn contextual_chips_row(
        &self,
        state: &State,
        palette: ShellPalette,
        animate_enter: bool,
    ) -> Stateful<Div> {
        let can_prefill = can_prefill_draft(self.draft.text());
        let group_label = if state.chat.session.is_some() {
            "Session starting points"
        } else {
            "Starting points"
        };
        div()
            .id("landing-starters")
            .scene_probe("landing-starters")
            .role(Role::Group)
            .aria_label(group_label)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .on_key_down(shell::roving)
            .children(contextual_chips(state).into_iter().enumerate().map(
                |(index, (text, title))| {
                    let tx = self.sender.clone();
                    let chip = gpui_view::action_button_with_body(
                        format!("landing-suggestion-{index}"),
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if can_prefill {
                                palette.secondary_ink
                            } else {
                                palette.tertiary_ink
                            }))
                            .child(title),
                        chip_aria_label(title, text, can_prefill),
                        None,
                        Rc::new(move || {
                            if can_prefill {
                                let _ = tx.try_send(Action::Prefill(text));
                            }
                        }),
                    )
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(32.))
                    .px(px(13.))
                    .py_0()
                    .rounded(px(20.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.sheet))
                    .when(!can_prefill, |chip| chip.opacity(0.65))
                    .hover(move |style| {
                        if can_prefill {
                            style
                                .border_color(rgb(palette.accent_line))
                                .text_color(rgb(palette.current_ink))
                                .bg(rgb(palette.current))
                        } else {
                            style
                        }
                    })
                    .focus_visible(move |style| style.shadow(shell::glow(palette)));
                    if animate_enter {
                        motion::enter_nth(chip, format!("landing-starter-in-{index}"), index)
                            .into_any_element()
                    } else {
                        chip.into_any_element()
                    }
                },
            ))
    }

    fn running_owner_block(
        &self,
        kind: RunningOwnerKind,
        rows: &[&RunningOwnerRow],
        revision: Option<u64>,
        palette: ShellPalette,
        compact: bool,
    ) -> Stateful<Div> {
        let (section_id, link_id, heading, group_aria, target, glyph) = match kind {
            RunningOwnerKind::Subagent => (
                "empty-focus-subagents",
                "empty-focus-subagents-link",
                "Subagents",
                "Running subagents",
                shell::OpsNavTarget::Subagents,
                Icon::Bot,
            ),
            RunningOwnerKind::Shell => (
                "empty-focus-shells",
                "empty-focus-shells-link",
                "Shells",
                "Running shells",
                shell::OpsNavTarget::Shells,
                Icon::Terminal,
            ),
        };
        let count = rows.len();
        let tx = self.sender.clone();
        let header_link = gpui_view::action_button_with_body(
            link_id.into(),
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(heading),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(12.))
                        .text_color(rgb(palette.accent_graphic))
                        .child(count.to_string()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("↗"),
                ),
            format!("Open {heading}, {count} running"),
            None,
            Rc::new(move || {
                let _ = tx.try_send(Action::OpsNav(target));
            }),
        )
        .px_2()
        .py_1()
        .rounded(px(6.))
        .hover(move |style| shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(shell::glow(palette)));

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(4.))
            .child(header_link)
            .child(
                div()
                    .font_family(crate::fonts::MONO_FAMILY)
                    .text_size(px(11.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("ELAPSED"),
            );

        let tile_size = if compact { 34. } else { 36. };
        let visible_count = rows.len().min(RECENT_LIMIT);
        let items = rows
            .iter()
            .take(visible_count)
            .enumerate()
            .map(|(index, row)| {
                let inline_task = (row.kind == RunningOwnerKind::Subagent)
                    .then(|| row.task.clone())
                    .flatten();
                let meta_task = (row.kind == RunningOwnerKind::Shell)
                    .then_some(row.task.as_deref())
                    .flatten();
                let meta = [row.owner.as_deref(), meta_task]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ");
                let avatar = div()
                    .relative()
                    .flex_none()
                    .size(px(tile_size))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(shell::alpha(palette.accent_graphic, 0.22))
                    .bg(shell::alpha(palette.accent_graphic, 0.10))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        glyph,
                        if compact { 16. } else { 18. },
                        palette.accent_graphic,
                    ))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(10.))
                            .rounded_full()
                            .border_2()
                            .border_color(rgb(palette.chrome))
                            .bg(rgb(palette.success_graphic)),
                    );
                let action = match (row.kind, revision) {
                    (RunningOwnerKind::Subagent, Some(rev)) => {
                        Action::Intent(Intent::SelectSession {
                            revision: rev,
                            session_id: row.id.clone(),
                        })
                    }
                    _ => Action::OpsNav(target),
                };
                let tx = self.sender.clone();
                let row_id = match row.kind {
                    RunningOwnerKind::Subagent => format!("empty-focus-subagent-{}", row.id),
                    RunningOwnerKind::Shell => format!("empty-focus-shell-{}", row.id),
                };
                gpui_view::action_button_with_body(
                    row_id,
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .min_h(px(if compact { 52. } else { 60. }))
                        .px_3()
                        .py(px(if compact { 6. } else { 9. }))
                        .when(index + 1 < visible_count, |el| {
                            el.border_b_1().border_color(rgb(palette.divider))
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
                                        .child(match inline_task {
                                            Some(task) => format!("{}  {task}", row.name),
                                            None => row.name.clone(),
                                        }),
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
                        .when_some(row.elapsed.clone(), |line, elapsed| {
                            line.child(
                                div()
                                    .flex_none()
                                    .font_family(crate::fonts::MONO_FAMILY)
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(elapsed),
                            )
                        })
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(15.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child("›"),
                        ),
                    owner_row_aria_label(row),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(action.clone());
                    }),
                )
                .w_full()
                .p_0()
                .hover(move |style| shell::raise(style, palette))
                .focus_visible(move |style| style.shadow(shell::glow(palette)))
            });

        column()
            .id(section_id)
            .scene_probe(section_id)
            .role(Role::Group)
            .aria_label(group_aria)
            .gap(px(6.))
            .child(header)
            .child(
                div()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.chrome))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_key_down(shell::roving)
                    .children(items),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn empty_focus_body(
        &self,
        state: &State,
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
        let owners = running_owners(state, now);
        let subagents: Vec<&RunningOwnerRow> = owners
            .iter()
            .filter(|row| row.kind == RunningOwnerKind::Subagent)
            .collect();
        let shells: Vec<&RunningOwnerRow> = owners
            .iter()
            .filter(|row| row.kind == RunningOwnerKind::Shell)
            .collect();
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
            .id("empty-focus-actions")
            .scene_probe("empty-focus-actions")
            .role(Role::Group)
            .aria_label("Workspace navigation")
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .on_key_down(shell::roving)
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

        let show_sessions = !rows.is_empty() || owners.is_empty();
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
                    .when(!subagents.is_empty(), |col| {
                        col.child(self.running_owner_block(
                            RunningOwnerKind::Subagent,
                            &subagents,
                            revision,
                            palette,
                            compact,
                        ))
                    })
                    .when(!shells.is_empty(), |col| {
                        col.child(self.running_owner_block(
                            RunningOwnerKind::Shell,
                            &shells,
                            revision,
                            palette,
                            compact,
                        ))
                    })
                    .when(show_sessions, |col| {
                        col.child(heading_row).child(self.empty_session_rows(
                            rows,
                            revision,
                            now,
                            palette,
                            "landing-recent",
                            compact,
                        ))
                    })
                    .when(state.chat.session.is_some(), |col| {
                        col.child(self.contextual_chips_row(state, palette, false))
                    })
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

fn folder_tail(path: &str) -> String {
    let parts: Vec<_> = path.rsplit('/').take(2).collect();
    match parts.as_slice() {
        [last, parent] if path.chars().count() > 44 => format!("…/{parent}/{last}"),
        _ => path.to_owned(),
    }
}

fn chat_folder(selected: Option<&str>) -> String {
    selected.map_or_else(
        || "No workspace chosen: this chat uses the server default".to_owned(),
        |folder| format!("Sending to {folder}"),
    )
}

fn picker_name(selected: Option<&str>) -> String {
    format!(
        "Choose the workspace for this chat. {}",
        chat_folder(selected)
    )
}

fn landing_picker(
    body: impl IntoElement,
    selected: Option<&str>,
    open: bool,
    activate: Rc<dyn Fn()>,
) -> Stateful<Div> {
    gpui_view::action_button_with_body(
        "landing-workspace".into(),
        body,
        picker_name(selected),
        Some(open),
        activate,
    )
    .aria_expanded(open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::shell_palette;

    #[test]
    fn the_new_chat_folder_picker_is_named_with_the_folder_the_chat_will_use() {
        use gpui::Element as _;
        let named = |selected| {
            let picker = landing_picker(div(), selected, false, Rc::new(|| {})).into_element();
            let mut node = gpui::accesskit::Node::new(Role::Button);
            picker.write_a11y_info(&mut node);
            node.label().map(str::to_owned)
        };
        assert_eq!(
            named(None).as_deref(),
            Some(
                "Choose the workspace for this chat. No workspace chosen: this chat uses the server default"
            )
        );
        assert_eq!(
            named(Some("/work/second-root")).as_deref(),
            Some("Choose the workspace for this chat. Sending to /work/second-root")
        );
    }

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
    fn a_home_whose_older_chats_are_not_listed_yet_does_not_claim_there_are_none() {
        let mut state = ready_state();
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::SessionPage {
                items: vec![],
                next: Some("older".into()),
            },
        });
        assert!(!empty_summary(&state).detail.contains("No sessions yet"));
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
    fn scenery_keeps_its_proportions_and_its_sun_in_every_frame() {
        for (width, height) in [
            (101., 120.),
            (400., 113.),
            (462., 154.),
            (180., 94.),
            (900., 113.),
        ] {
            let (scale, left, top) = scenery_fit(width, height);
            assert!(
                scale * SCENERY_WIDTH >= width - 0.01,
                "{width}x{height} leaves a gap"
            );
            assert!(left <= 0.01 && left + scale * SCENERY_WIDTH >= width - 0.01);
            assert!(top <= 0.01 && (top + scale * SCENERY_HEIGHT - height).abs() < 0.01);
            let sun = left + scale * SCENERY_SUN_X;
            assert!(
                sun > 0. && sun < width,
                "{width}x{height} cuts the sun off at {sun}"
            );
        }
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

    #[test]
    fn empty_summary_counts_running_subagents_and_shells_when_no_ordinary_session_runs() {
        let mut state = ready_state();
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::SessionPage {
                items: Vec::new(),
                next: None,
            },
        });
        state.team = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::Team {
                session_id: "ses_root".into(),
                total: 1,
                active: 1,
                next: None,
                paging: ui::Read::Unavailable,
                costs_error: None,
                unattributed_shells: 0,
                shells_partial: false,
                children: vec![ui::TeamChild {
                    session_id: "ses_child_1".into(),
                    title: "Verify release build".into(),
                    status: "running".into(),
                    agent: Some("Atlas".into()),
                    created: Some(1_765_526_300_000),
                    ..Default::default()
                }],
                shells: Vec::new(),
            },
        });
        state.team_shell_records = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: vec![crate::team::ShellRecord {
                id: "sh_1".into(),
                owner_id: "ses_child_1".into(),
                command: "cargo test --workspace".into(),
                status: "running".into(),
                started_at: 1_765_526_340_000.0,
                completed_at: None,
                cwd: Some("/tmp/repo".into()),
                shell: Some("zsh".into()),
                pid: Some(4242),
                exit: None,
                owner_agent: Some("Atlas".into()),
                owner_title: Some("Verify release build".into()),
                project_id: None,
            }],
        });
        let summary = empty_summary(&state);
        assert_eq!(summary.eyebrow, "RUNNING NOW");
        assert_eq!(summary.headline, "2 active tasks");
        assert!(summary.detail.contains("1 subagent"));
        assert!(summary.detail.contains("1 shell"));
        if let ui::Read::Ready(team) = &mut state.team {
            team.value.shells_partial = true;
        }
        assert!(empty_summary(&state).detail.contains("1+ shells"));
        assert_eq!(summary.tone, shell::Tone::Running);
    }

    #[test]
    fn running_owners_collects_active_subagents_and_shells_with_live_elapsed_and_aria_labels() {
        let now = 1_765_526_400_000;
        let mut state = ready_state();
        state.team = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::Team {
                session_id: "ses_root".into(),
                total: 2,
                active: 1,
                next: None,
                paging: ui::Read::Unavailable,
                costs_error: None,
                unattributed_shells: 0,
                shells_partial: false,
                children: vec![
                    ui::TeamChild {
                        session_id: "ses_child_1".into(),
                        title: "Verify release build".into(),
                        status: "running".into(),
                        agent: Some("Atlas".into()),
                        created: Some(now - 100_000),
                        ..Default::default()
                    },
                    ui::TeamChild {
                        session_id: "ses_child_done".into(),
                        title: "Completed check".into(),
                        status: "completed".into(),
                        agent: Some("Iris".into()),
                        created: Some(now - 200_000),
                        ..Default::default()
                    },
                ],
                shells: Vec::new(),
            },
        });
        state.team_shell_records = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: vec![crate::team::ShellRecord {
                id: "sh_1".into(),
                owner_id: "ses_child_1".into(),
                command: "cargo test --workspace".into(),
                status: "running".into(),
                started_at: (now - 3_665_000) as f64,
                completed_at: None,
                cwd: Some("/tmp/repo".into()),
                shell: Some("zsh".into()),
                pid: Some(4242),
                exit: None,
                owner_agent: Some("Atlas".into()),
                owner_title: Some("Verify release build".into()),
                project_id: None,
            }],
        });
        let owners = running_owners(&state, now);
        assert_eq!(owners.len(), 2);
        assert_eq!(owners[0].kind, RunningOwnerKind::Subagent);
        assert_eq!(owners[0].elapsed.as_deref(), Some("01:40"));
        assert_eq!(owners[0].name, "Atlas");
        assert_eq!(owners[0].task.as_deref(), Some("Verify release build"));
        assert!(owner_row_aria_label(&owners[0]).contains("elapsed 01:40"));
        assert_eq!(owners[1].kind, RunningOwnerKind::Shell);
        assert_eq!(owners[1].elapsed.as_deref(), Some("1:01:05"));
        assert!(owner_row_aria_label(&owners[1]).contains("owner Verify release build"));
        assert_eq!(live_elapsed(now, now + 1), None);
        assert_eq!(live_elapsed(now, 42), None);
    }

    #[test]
    fn contextual_chips_distinguish_empty_and_selected_empty_and_never_overwrite_nonempty_draft() {
        let mut state = ready_state();
        let empty_chips = contextual_chips(&state);
        assert_eq!(empty_chips.len(), shell::STARTERS.len());
        assert_eq!(empty_chips[0].1, "Explain");

        state.chat.session = Some(ui::SessionRow {
            id: "ses_empty".into(),
            title: "Fresh session".into(),
            directory: Some("/tmp/repo".into()),
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        let selected_chips = contextual_chips(&state);
        assert_eq!(selected_chips.len(), 4);
        assert_eq!(selected_chips[0].1, "Review diff");

        assert!(can_prefill_draft(""));
        assert!(!can_prefill_draft("   \n\t "));
        assert!(!can_prefill_draft("keep my existing draft"));
        assert!(
            chip_aria_label("Review diff", "Review working tree changes", true)
                .contains("Fill composer with:")
        );
        assert!(
            chip_aria_label("Review diff", "Review working tree changes", false)
                .contains("will not overwrite")
        );
    }

    #[test]
    fn scenery_aria_label_includes_status_headline_and_detail() {
        let summary = EmptySummary {
            eyebrow: "RUNNING NOW",
            headline: "2 active tasks".into(),
            detail: "1 repository · 1 subagent · 1 shell".into(),
            tone: shell::Tone::Running,
        };
        assert_eq!(
            scenery_aria_label(&summary),
            "RUNNING NOW: 2 active tasks. 1 repository · 1 subagent · 1 shell"
        );
    }
}
