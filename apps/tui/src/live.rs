use crate::{
    chrome::{self, BACKGROUND, INFO, LABEL, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::style,
    ink,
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

/// The status row above the composer while a unit runs: a breathing dot, the shimmering
/// `Working` label (toward amber once no event has arrived for 20 s), the dim elapsed time and
/// interrupt key, the running subagents and the cost; then the current step on a ` └ ` line.
pub(crate) fn summary_rows(app: &App, width: usize) -> Vec<Line> {
    use crate::rail::side::Summary;
    crate::rail::side::live_summary(app, width.saturating_sub(6))
        .into_iter()
        .map(|line| {
            let (text, color, bold) = match line {
                Summary::Sky(stars, sun) => {
                    let start = stars
                        .char_indices()
                        .nth(sun)
                        .map_or(stars.len(), |(at, _)| at);
                    let (before, after) = stars.split_at(start);
                    return chrome::line(
                        vec![
                            (style(TEXT, BACKGROUND, false), "   ".into()),
                            (style(INFO, BACKGROUND, false), before.into()),
                            (style(WARNING, BACKGROUND, true), "☀".into()),
                            (
                                style(INFO, BACKGROUND, false),
                                after.strip_prefix(' ').unwrap_or(after).into(),
                            ),
                        ],
                        width,
                        BACKGROUND,
                    );
                }
                Summary::Landscape(text) => (text, INFO, false),
                Summary::Title(text) => (text, SUCCESS, true),
                Summary::Text(text) => (text, TEXT, false),
                Summary::Heading(text) => (text, INFO, true),
                Summary::Detail(text) => (text, SUBDUED, false),
                Summary::Links => ("↳ Team /team   ↳ Review /reviews".into(), LABEL, false),
            };
            chrome::line(
                vec![
                    (style(TEXT, BACKGROUND, false), "   ".into()),
                    (style(color, BACKGROUND, bold), text),
                ],
                width,
                BACKGROUND,
            )
        })
        .collect()
}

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
