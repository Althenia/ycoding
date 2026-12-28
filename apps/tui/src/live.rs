use crate::{
    atelier::{Hotspot, Intent},
    chrome::{self, BACKGROUND, INFO, LABEL, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::style,
    ink,
    palette::Command,
    session::App,
    terminal::{self, Line},
};

pub(crate) fn shown(app: &App) -> bool {
    app.id.is_some()
        && app.online
        && (app.transcript.running || crate::rail::side::has_running_work(app))
}

pub(crate) fn moving(app: &App) -> bool {
    shown(app) && app.transcript.running && app.settings.animations() && !app.transcript.still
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

pub(crate) fn rows(app: &App, width: usize) -> Vec<Line> {
    if !shown(app) {
        return Vec::new();
    }
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let motion = moving(app).then(|| ink::sample(now));
    let tone = ink::token(app, INFO);
    let dot = match motion {
        Some(time) => {
            let phase = (time % ink::BREATHE_MS) as f64 / ink::BREATHE_MS as f64;
            let weight = (1.0 - (phase * std::f64::consts::TAU).cos()) / 2.0;
            ink::mix(tone, ink::token(app, BACKGROUND), 0.36 * weight)
        }
        None => tone,
    };
    let running = app.transcript.running;
    let label = if running { "Working" } else { "Background" };
    let inks = ink::shimmer(app, tone, label.chars().count(), motion);
    let mut spans = vec![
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
    let mut room = width.saturating_sub(5 + label.len());
    let mut append = |text: String| {
        let needed = terminal::cell_width(&text) + 3;
        if needed <= room {
            room -= needed;
            spans.push((style(LABEL, BACKGROUND, false), format!(" · {text}")));
        }
    };
    if running
        && let Some(at) = app
            .transcript
            .execution_started
            .or_else(|| {
                app.transcript
                    .newest()
                    .iter()
                    .rev()
                    .find(|message| message["type"] == "user")
                    .and_then(|message| message["time"]["created"].as_u64())
            })
            .filter(|at| *at <= now)
    {
        append(crate::message::duration(now - at));
    }
    let agents = crate::composer::active_agents(app);
    if agents > 0 {
        append(crate::sheet_view::plural(agents, "subagent"));
    }
    let shells = crate::composer::running(app);
    if shells > 0 {
        append(crate::sheet_view::noun(
            &crate::composer::running_label(app),
            "shell",
        ));
    }
    if running && let Some(key) = crate::atelier::key_label(app, "session_interrupt") {
        append(format!("{key} to interrupt"));
    }
    let (cost, color) = crate::atelier::cost(app);
    if color != SUBDUED {
        append(cost);
    }
    vec![chrome::line(spans, width, BACKGROUND)]
}
