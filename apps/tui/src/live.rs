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
        && (app.transcript.running
            || crate::rail::side::has_running_work(app)
            || app.transcript.waiting_for_space())
}

pub(crate) fn moving(app: &App) -> bool {
    shown(app)
        && app.transcript.running
        && !app.transcript.waiting_for_space()
        && app.sheets.view == crate::sheet::View::Focus
        && crate::intro::animate(app)
        && crate::intro::exposed(app)
}

pub(crate) fn links() -> [(&'static str, Intent); 3] {
    [
        ("↳ Team", Intent::Run(Command::Swarm)),
        ("↳ Office", Intent::Office),
        ("↳ Review", Intent::Run(Command::Reviews)),
    ]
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

pub(crate) fn rows(app: &App, width: usize, hits: &mut Vec<Hotspot>) -> Vec<Line> {
    if !shown(app) || width < 6 {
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
    let delayed = app
        .transcript
        .last_progress
        .filter(|_| running && width >= 55 && app.transcript.info["model"]["providerID"] == "grok")
        .map(|last| last.elapsed().as_secs())
        .filter(|seconds| *seconds >= 15)
        .map(|seconds| format!("Grok · no progress for {seconds}s"));
    let label = if app.transcript.waiting_for_space() {
        "Waiting for disk space"
    } else if running {
        delayed.as_deref().unwrap_or("Working")
    } else {
        "Background"
    };
    let signal = if running
        && !app.transcript.waiting_for_space()
        && app.settings.animations()
        && app.settings.braille_wires()
        && !app.transcript.still
    {
        crate::team_motion::signal(app)
    } else {
        "●".into()
    };
    let start = 4 + terminal::cell_width(&signal);
    let label = terminal::trim_cells(label, width.saturating_sub(start));
    let inks = ink::shimmer(app, tone, label.chars().count(), motion);
    let mut spans = vec![
        (style(TEXT, BACKGROUND, false), "   ".into()),
        (style(dot, BACKGROUND, false), signal),
        (style(TEXT, BACKGROUND, false), " ".into()),
    ];
    spans.extend(
        label
            .chars()
            .zip(inks)
            .map(|(glyph, ink)| (style(ink, BACKGROUND, true), glyph.to_string())),
    );
    let end = start + terminal::cell_width(&label);
    let mut right = width.saturating_sub(3).max(end);
    let interrupt = app
        .keymap
        .platform("session_interrupt", false)
        .split(", ")
        .next()
        .filter(|key| !key.is_empty() && app.live_interrupt())
        .map(|key| format!("{}  Interrupt", if key == "Escape" { "Esc" } else { key }))
        .filter(|text| terminal::cell_width(text) + end + 3 <= right);
    if let Some(text) = &interrupt {
        right -= terminal::cell_width(text) + 3;
    }
    hits.push(Hotspot {
        row: 0,
        cols: 3..end,
        intent: Intent::Destination("team"),
    });
    if let Some(text) = interrupt {
        let start = right + 3;
        spans.push((style(TEXT, BACKGROUND, false), " ".repeat(start - end)));
        hits.push(Hotspot {
            row: 0,
            cols: start..start + terminal::cell_width(&text),
            intent: Intent::Run(Command::Interrupt),
        });
        spans.push((style(LABEL, BACKGROUND, false), text));
    }
    vec![chrome::line(spans, width, BACKGROUND)]
}
