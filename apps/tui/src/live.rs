use crate::{
    atelier::{Hotspot, Intent},
    chrome::{self, BACKGROUND, INFO, LABEL, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::style,
    ink,
    palette::Command,
    session::App,
    terminal::{self, Line},
};

pub(crate) const STALL_MS: u64 = 20_000;

/// Whether the live row draws: only while the newest unit runs.
pub(crate) fn shown(app: &App) -> bool {
    app.id.is_some() && app.transcript.running
}

/// Whether the live row animates: the shimmer and the breathing dot move only while it is shown
/// and animations are on.
pub(crate) fn moving(app: &App) -> bool {
    shown(app) && app.settings.animations() && !app.transcript.still
}

pub(crate) fn links() -> [(&'static str, Intent); 3] {
    [
        ("↳ Team", Intent::Run(Command::Swarm)),
        ("↳ Office", Intent::Office),
        ("↳ Review", Intent::Run(Command::Reviews)),
    ]
}

fn actions<const N: usize>(
    items: [(&str, Intent); N],
    width: usize,
    row: usize,
    spots: &mut Vec<Hotspot>,
) -> Line {
    let mut x = 3;
    let mut spans = vec![(style(TEXT, BACKGROUND, false), "   ".to_owned())];
    for (text, intent) in items {
        let end = x + terminal::cell_width(text);
        if end > width {
            break;
        }
        spans.push((style(INFO, BACKGROUND, false), text.to_owned()));
        spots.push(Hotspot {
            row,
            cols: x..end,
            intent,
        });
        if end + 2 > width {
            break;
        }
        spans.push((style(TEXT, BACKGROUND, false), "  ".into()));
        x = end + 2;
    }
    chrome::line(spans, width, BACKGROUND)
}

pub(crate) fn starters(
    app: &App,
    width: usize,
    height: usize,
    row: usize,
    spots: &mut Vec<Hotspot>,
) -> Option<Line> {
    if height < 30
        || width < 96
        || app.id.is_none()
        || !app.draft.text().is_empty()
        || !app.draft.images().is_empty()
        || !crate::rail::side::has_running_work(app)
    {
        return None;
    }
    let prompts = [
        ("› Start a meeting", Intent::Run(Command::Meetings)),
        ("› Explore a bicycle", Intent::Prefill("Show an interactive 3D bicycle assembly with selectable parts.".into())),
        ("› Test VS Code", Intent::Prefill("Help me test VS Code integration in this workspace.".into())),
        ("› Rollout scenarios", Intent::Prefill("Compare interactive rollout scenarios by audience size and days without sending invitations.".into())),
        ("› Open artifacts", Intent::Run(Command::Files)),
    ];
    Some(actions(prompts, width, row, spots))
}

pub(crate) fn summary_rows(app: &App, width: usize, spots: &mut Vec<Hotspot>) -> Vec<Line> {
    let room = width.saturating_sub(6);
    let rows = crate::rail::side::live_summary(app, room);
    if rows.is_empty() {
        return Vec::new();
    }
    let height = rows.len() + if room < 64 { 2 } else { 0 };
    let mut canvas = crate::projects::Canvas::new((width, height));
    draw_summary(&mut canvas, spots, rows, (3, 0, room, height));
    canvas.frame(None).lines
}

pub(crate) fn draw_summary(
    canvas: &mut crate::projects::Canvas,
    spots: &mut Vec<Hotspot>,
    rows: Vec<crate::rail::side::Summary>,
    (x, y, width, bottom): (usize, usize, usize, usize),
) {
    use crate::rail::side::{Summary, landscape, sky};
    if rows.is_empty() || width == 0 || y >= bottom {
        return;
    }
    let end = x + width;
    let stacked = width < 64;
    let art = if stacked {
        width
    } else {
        width.saturating_sub(44).min(width / 2)
    };
    let start = end - art;
    let banner = y + if stacked { 2 } else { 0 };
    let limit = if stacked {
        end
    } else {
        start.saturating_sub(1)
    };
    for at in y..(banner + 3).min(bottom) {
        canvas.band(x, at, width, chrome::CHROME);
        canvas.text(x, at, end, "▌", chrome::ACTIVE, true);
    }
    let (stars, sun) = sky(art);
    canvas.text(start, y, end, &stars, INFO, false);
    canvas.text(start + sun, y, end, "☀", WARNING, true);
    if y + 1 < bottom {
        canvas.text(start, y + 1, end, &landscape(art), INFO, false);
        if !stacked && y + 2 < bottom {
            canvas.text(
                start,
                y + 2,
                end,
                &"▁▂▁▃▂▂▁▂▄▂▃▂▁▁▃▂▁".repeat(art.div_ceil(16)),
                SUCCESS,
                false,
            );
        }
    }
    for (at, row) in (banner..bottom).zip(rows) {
        let header = at < banner + 3;
        let right = if header { limit } else { end };
        let left = if header { x + 2 } else { x };
        let (text, ink, bold, from) = match row {
            Summary::Links => {
                let mut at_x = left;
                for (label, intent) in links() {
                    let next = at_x + terminal::cell_width(label);
                    if next > right {
                        break;
                    }
                    canvas.band(at_x, at, next - at_x, chrome::RAISED);
                    canvas.text(at_x, at, right, label, INFO, false);
                    spots.push(Hotspot {
                        row: at,
                        cols: at_x..next,
                        intent,
                    });
                    at_x = next + 2;
                }
                continue;
            }
            Summary::Title(text) => (text, SUCCESS, true, left),
            Summary::Text(text) => (text, TEXT, false, left),
            Summary::Heading(text) => (text, LABEL, true, left + 3),
            Summary::Detail(text) => {
                canvas.text(left + 1, at, right, "▪", SUCCESS, false);
                (text, SUBDUED, false, left + 3)
            }
            Summary::Work(mark, ink, text) => {
                canvas.text(left, at, right, mark, ink, true);
                (text, TEXT, false, left + 3)
            }
        };
        canvas.text(
            from,
            at,
            right,
            &terminal::trim_cells(&text, right.saturating_sub(from)),
            ink,
            bold,
        );
    }
}

/// The status row above the composer while a unit runs: a breathing dot, the shimmering
/// `Working` label (toward amber once no event has arrived for 20 s), the dim elapsed time and
/// interrupt key, the running subagents and the cost; then the current step on a ` └ ` line.
pub(crate) fn rows(app: &App, width: usize) -> Vec<Line> {
    if !shown(app) {
        return Vec::new();
    }
    let resident = app.transcript.newest();
    let start = resident
        .iter()
        .rposition(|message| message["type"] == "user")
        .unwrap_or(0);
    let messages = resident[start..].iter().collect::<Vec<_>>();
    let Some(live) = crate::sheet::live(&messages) else {
        return Vec::new();
    };
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let motion = moving(app).then(|| ink::sample(now));
    let stalled = live
        .latest
        .is_some_and(|latest| now.saturating_sub(latest) >= STALL_MS);
    let tone = if stalled {
        ink::mix(ink::token(app, INFO), ink::token(app, WARNING), 0.8)
    } else {
        ink::token(app, INFO)
    };
    let dot = match motion {
        Some(time) => {
            let phase = (time % ink::BREATHE_MS) as f64 / ink::BREATHE_MS as f64;
            let weight = (1.0 - (phase * std::f64::consts::TAU).cos()) / 2.0;
            ink::mix(tone, ink::token(app, BACKGROUND), 0.36 * weight)
        }
        None => tone,
    };
    let label = "Working";
    let inks = ink::shimmer(app, tone, label.chars().count(), motion);
    let mut spans: Vec<(crate::style::ContentStyle, String)> = vec![
        (style(TEXT, BACKGROUND, false), "   ".into()),
        (style(dot, BACKGROUND, false), "●".into()),
        (style(TEXT, BACKGROUND, false), " ".into()),
    ];
    spans.extend(
        label
            .chars()
            .zip(inks)
            .map(|(glyph, ink)| (style(ink, BACKGROUND, true), glyph.to_string())),
    );
    let mut meta = Vec::new();
    if let Some(started) = live.started.filter(|started| now >= *started) {
        meta.push(crate::message::duration(now - started));
    }
    if width >= 60
        && let Some(key) = crate::atelier::key_label(app, "session_interrupt")
    {
        meta.push(format!("{key} to interrupt"));
    }
    if !meta.is_empty() {
        spans.push((
            style(LABEL, BACKGROUND, false),
            format!("  ({})", meta.join(" · ")),
        ));
    }
    let mut tail = Vec::new();
    if !stalled || width >= 72 {
        if app.subagents > 0 {
            tail.push(format!(
                "{} subagent{}",
                app.subagents,
                if app.subagents == 1 { "" } else { "s" }
            ));
        }
        let (cost, cost_ink) = crate::atelier::cost(app);
        if cost_ink != SUBDUED {
            tail.push(cost);
        }
    }
    if stalled {
        tail.push("no events for 20s".into());
    }
    if !tail.is_empty() {
        spans.push((
            style(LABEL, BACKGROUND, false),
            format!(" · {}", tail.join(" · ")),
        ));
    }
    let detail = format!(
        "     └ {} · {} step{}",
        terminal::trim_cells(&live.current, width.saturating_sub(24)),
        live.steps,
        if live.steps == 1 { "" } else { "s" }
    );
    vec![
        chrome::empty(width),
        chrome::line(spans, width, BACKGROUND),
        chrome::body(&detail, LABEL, 0, width),
    ]
}
