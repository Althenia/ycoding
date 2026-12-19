use super::{Item, MODES, Op, Screen, State, label};
use crate::{
    chrome::{ERROR, INFO, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::{self, CompactOption, CompactPanel, PANEL, Panel, row, style},
    session::App,
    style::Color,
    terminal::{self, cell_width, safe, trim_cells},
    wire::field,
};

pub(super) fn items(state: &State) -> Vec<Item> {
    use Item::*;
    if state.room["meeting_id"].is_null() {
        return vec![Start, Refresh];
    }
    let mut rows = vec![Chat, Transcript, Notes];
    if state.phase() == "ready" {
        rows.push(Leave);
    } else if state.active() {
        rows.extend([Mode, Enable, Mute, Interrupt, Speak, Leave]);
    } else {
        rows.push(Start);
    }
    rows.extend([Activity, Refresh]);
    rows
}

pub(super) fn usable(size: (usize, usize)) -> bool {
    size.0 >= 28 && size.1 >= 10
}

fn model_name(model: &serde_json::Value) -> Option<String> {
    let mut text = format!("{}/{}", field(model, "providerID")?, field(model, "id")?);
    for key in ["profile", "variant"] {
        if let Some(name) = field(model, key).filter(|s| label(s)) {
            text.push_str(" · ");
            text.push_str(name);
        }
    }
    Some(text)
}

fn work(app: &App) -> &'static str {
    if !super::attached(app) {
        "Open Session"
    } else if !app.online || !app.fresh {
        "Sync pending"
    } else if app
        .decisions
        .iter()
        .any(|p| Some(&p.session) == app.id.as_ref())
    {
        "Review pending"
    } else if app.transcript.running {
        "Working"
    } else {
        "Open Session"
    }
}

fn entry(app: &App, item: Item, width: usize) -> CompactOption {
    let state = &app.meeting;
    let room = &state.room;
    let (title, value, ink, detail) = match item {
        Item::Start => {
            if app.capabilities.meeting_ready() {
                (
                    "Start meeting capture",
                    app.capabilities.meeting_short(),
                    SUCCESS,
                    None,
                )
            } else {
                (
                    "Start meeting capture [disabled]",
                    app.capabilities.meeting_short(),
                    WARNING,
                    Some(app.capabilities.meeting_issue()),
                )
            }
        }
        Item::Mode => {
            let label = MODES
                .iter()
                .find(|(m, _)| room["mode"] == *m)
                .map_or("Unknown", |(_, label)| *label);
            (
                if width < 38 { "Mode" } else { "Participation" },
                label.to_owned(),
                INFO,
                None,
            )
        }
        Item::Enable => {
            if room["speaking_enabled"] == true {
                ("Speak enabled", "On".into(), SUCCESS, None)
            } else {
                ("Speak enabled", "Off".into(), SUBDUED, None)
            }
        }
        Item::Chat => ("Private chat", work(app).into(), INFO, None),
        Item::Activity => ("Activity", "Details".into(), INFO, None),
        Item::Transcript => ("Transcript", "Read".into(), INFO, None),
        Item::Notes => ("Summary & actions", "Read".into(), INFO, None),
        Item::Mute if room["muted"] == true => ("Unmute", "Muted".into(), WARNING, None),
        Item::Mute => ("Mute", "Unmuted".into(), TEXT, None),
        Item::Interrupt => (
            "Interrupt speech",
            if room["speaking"] == true {
                "Speaking".into()
            } else {
                String::new()
            },
            WARNING,
            None,
        ),
        Item::Speak if state.can_speak() => ("Speak…", "Review first".into(), WARNING, None),
        Item::Speak => (
            "Speak…",
            "Not available in this meeting".into(),
            SUBDUED,
            None,
        ),
        Item::Leave => ("Leave meeting", "Keep chat".into(), ERROR, None),
        Item::Refresh => ("Refresh", String::new(), SUBDUED, None),
    };
    let value = trim_cells(&safe(&value), width.saturating_sub(11 + cell_width(title)));
    CompactOption {
        title: title.into(),
        description: None,
        value: (!value.is_empty()).then_some((value, ink)),
        detail,
    }
}

fn hint(app: &App, name: &str) -> String {
    app.keymap.label(name, false).unwrap_or_else(|| "—".into())
}

fn notice(app: &App, item: Item) -> String {
    let state = &app.meeting;
    if !app.online {
        return "Offline · controls unavailable".into();
    }
    if let Some(op) = state.pending.filter(|op| op.writes()) {
        return match op {
            Op::Start => "Starting meeting capture…",
            Op::Speak => "Submitting reviewed speech…",
            Op::Leave => "Leaving meeting…",
            _ => "Updating voice controls…",
        }
        .into();
    }
    if let Some(error) = &state.read_error {
        return format!("Refresh · {error}");
    }
    if let Some(error) = &state.feedback {
        if state.room["meeting_id"].is_null()
            && !app.capabilities.meeting_ready()
            && error == &app.capabilities.meeting_issue()
        {
            return String::new();
        }
        return error.clone();
    }
    if !state.fresh && item != Item::Start {
        return "Checking meeting…".into();
    }
    if let Some(reason) = field(&state.room, "reason") {
        return reason.to_owned();
    }
    if state.room["meeting_id"].is_null() {
        if !app.capabilities.loaded {
            return "Checking meeting readiness…".into();
        }
        if !app.capabilities.meeting_ready() {
            return String::new();
        }
        return "Chat-first: paste a Meet URL in chat or press Enter to start".into();
    }
    let room = &state.room;
    let mut info = ["live_provider", "live_model", "live_profile", "voice"]
        .into_iter()
        .filter_map(|name| field(room, name))
        .filter(|text| label(text))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if let Some(ms) = room["latency_ms"].as_u64() {
        info.push(format!("{ms} ms"));
    }
    if let Some(ms) = room["dropped_audio_ms"].as_u64().filter(|ms| *ms > 0) {
        info.push(format!("{ms} ms dropped"));
    }
    info.join(" · ")
}

pub(crate) fn panel(app: &App, size: (usize, usize)) -> Panel {
    layout(app, size).panel
}

pub(super) fn layout(app: &App, size: (usize, usize)) -> CompactPanel {
    let state = &app.meeting;
    if !usable(size) {
        return dialog::compact_panel("Enlarge to 28×10", &[], 0, "Esc back", &[], size);
    }
    if state.reading()
        || matches!(
            state.screen,
            Screen::Speech | Screen::Review | Screen::Activity
        )
    {
        return document(app, size);
    }
    let title = if state.room["meeting_id"].is_null() {
        "Meeting capture".into()
    } else {
        format!("Google Meet · {}", state.phase())
    };
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let controls = items(state);
    let selected = state.selected.min(controls.len() - 1);
    let options = controls
        .iter()
        .map(|item| entry(app, *item, width))
        .collect::<Vec<_>>();
    let submit = hint(app, "dialog.select.submit");
    let meeting_provider = app
        .capabilities
        .meeting_provider
        .as_deref()
        .unwrap_or("google");
    let help = match controls[selected] {
        Item::Start if app.capabilities.meeting_ready() => {
            "Or paste a Google Meet URL in chat to start lazily".to_owned()
        }
        Item::Start => {
            format!("Set meeting.enable and meeting.{meeting_provider}.profile in ycoding.json")
        }
        Item::Activity => "Connection, playback and private work".to_owned(),
        Item::Mute => "Mute stops playback, not capture · leave to stop capture".to_owned(),
        Item::Interrupt => "Stop playback · private work continues".to_owned(),
        Item::Mode => "Select to cycle · Listen and Private never speak".to_owned(),
        Item::Enable => "Toggle speech · review public text separately".to_owned(),
        Item::Chat => "Private engineering Session · work continues after leaving".to_owned(),
        Item::Notes => "Summary, decisions and proposed actions · read only".to_owned(),
        Item::Speak => "Review public text · never include secrets".to_owned(),
        _ => "Private work stays in the Session".to_owned(),
    };
    let arrows = format!(
        "{}{}",
        hint(app, "dialog.select.prev"),
        hint(app, "dialog.select.next")
    );
    let notice = notice(app, controls[selected]);
    let help = if width < 42 {
        match controls[selected] {
            Item::Mute => "Playback only · not capture".to_owned(),
            Item::Mode => "Listen & Private stay silent".to_owned(),
            Item::Start => "Paste Meet URL in chat".to_owned(),
            _ => help,
        }
    } else {
        help
    };
    let footer_width = width.saturating_sub(10);
    let footer = [
        if width < 42 {
            format!("{arrows} · {submit} · esc")
        } else {
            format!("{arrows} move · {submit} select · esc back")
        },
        trim_cells(&safe(&notice), footer_width),
        trim_cells(&safe(&help), footer_width),
    ];
    dialog::compact_panel(&title, &options, selected, "", &footer, size)
}

pub(super) fn segment_meta(segment: &serde_json::Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(id) = field(segment, "id") {
        parts.push(id.to_owned());
    }
    if let Some(ms) = segment["start_ms"].as_u64() {
        parts.push(format!("{}:{:02}", ms / 60_000, ms / 1_000 % 60));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(super) fn segment_lines(segment: &serde_json::Value, width: usize) -> usize {
    let Some(text) = field(segment, "text") else {
        return 0;
    };
    let meta = segment_meta(segment).map_or(0, |meta| terminal::wrap(&meta, width).len());
    meta + terminal::wrap(text, width).len()
}

fn body(app: &App, width: usize) -> Vec<(String, Color, bool)> {
    let state = &app.meeting;
    let mut lines = Vec::new();
    let mut add = |text: &str, ink: Color, bold: bool| {
        for piece in terminal::wrap(text, width.saturating_sub(6)) {
            lines.push((piece, ink, bold));
        }
    };
    if state.screen == Screen::Review {
        add(&state.speech.text(), TEXT, false);
    } else if state.screen == Screen::Activity {
        let room = &state.room;
        add("PRIVATE SESSION", INFO, true);
        if let Some(title) = field(room, "title") {
            add(title, TEXT, true);
        }
        if let Some(id) = field(room, "session_id") {
            add(id, SUBDUED, false);
        }
        add(work(app), TEXT, false);
        if super::attached(app) && app.fresh && app.online {
            if let Some(agent) = field(&app.transcript.info, "agent") {
                add(&format!("Agent · {agent}"), TEXT, false);
            }
            if let Some(model) = model_name(&app.transcript.info["model"]) {
                add(&format!("Model · {model}"), TEXT, false);
            }
            if app.subagents > 0 {
                add(
                    &format!("Active subagents · {}", app.subagents),
                    TEXT,
                    false,
                );
            }
        }
        if let Some(model) = model_name(&room["engineering_model"]) {
            add(&format!("At start · {model}"), SUBDUED, false);
        }
        add("GOOGLE MEET", INFO, true);
        add(
            &format!(
                "{} · {}",
                state.phase(),
                field(room, "mode").unwrap_or("Unknown")
            ),
            TEXT,
            true,
        );
        if let Some(reason) = field(room, "reason") {
            add(reason, WARNING, false);
        }
        for (name, key) in [
            ("Provider", "live_provider"),
            ("Live model", "live_model"),
            ("Profile", "live_profile"),
            ("Voice", "voice"),
        ] {
            if let Some(value) = field(room, key).filter(|v| label(v)) {
                add(&format!("{name} · {value}"), TEXT, false);
            }
        }
        if let Some(ms) = room["latency_ms"].as_u64() {
            add(&format!("Latency · {ms} ms"), TEXT, false);
        }
        if let Some(ms) = room["dropped_audio_ms"].as_u64() {
            add(&format!("Dropped audio · {ms} ms"), TEXT, false);
        }
        add(
            if room["muted"] == true {
                "Playback muted"
            } else if room["speaking"] == true {
                "Speaking"
            } else {
                "Not speaking"
            },
            TEXT,
            false,
        );
    } else if state.notes.is_null() {
        add(
            if state.read_error.is_some() {
                "Evidence unavailable"
            } else {
                "Loading meeting evidence…"
            },
            SUBDUED,
            false,
        );
    } else if state.screen == Screen::Transcript {
        for segment in state.notes["segments"].as_array().into_iter().flatten() {
            if let Some(text) = field(segment, "text") {
                if let Some(meta) = segment_meta(segment) {
                    add(&meta, SUBDUED, false);
                }
                add(text, TEXT, false);
            }
        }
        if let Some(text) = field(&state.room, "partial_transcript") {
            add("Live", INFO, true);
            add(text, SUBDUED, false);
        }
    } else {
        let notes = &state.notes;
        if let Some(summary) = field(notes, "summary") {
            add("Summary", INFO, true);
            add(summary, TEXT, false);
        }
        if let Some(plan) = field(notes, "plan") {
            add("Plan", INFO, true);
            add(plan, TEXT, false);
        }
        for (heading, key) in [("Findings", "findings"), ("Proposed actions", "proposals")] {
            let items = notes[key].as_array().into_iter().flatten();
            let mut shown = false;
            for item in items {
                if let Some(text) = field(item, "text") {
                    if !shown {
                        add(heading, INFO, true);
                        shown = true;
                    }
                    let status = field(item, "status").unwrap_or("open");
                    add(&format!("{status} · {text}"), TEXT, false);
                    let sources = item["segment_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s.as_str())
                        .collect::<Vec<_>>();
                    if !sources.is_empty() {
                        add(&format!("Sources · {}", sources.join(", ")), SUBDUED, false);
                    }
                }
            }
        }
    }
    if lines.is_empty() {
        lines.push(("No transcript yet".into(), SUBDUED, false));
    }
    lines
}

pub(super) fn range(app: &App, size: (usize, usize)) -> (usize, usize) {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let page = height
        .saturating_sub(if state.screen == Screen::Review { 6 } else { 4 })
        .max(1);
    (page, body(app, width).len().saturating_sub(page))
}

fn document(app: &App, size: (usize, usize)) -> CompactPanel {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let review = state.screen == Screen::Review;
    let page = height.saturating_sub(if review { 6 } else { 4 }).max(1);
    let title = match state.screen {
        Screen::Activity => "Activity",
        Screen::Transcript => "Meet transcript",
        Screen::Notes => "Summary & actions",
        Screen::Speech => "Public speech · type a draft",
        _ => "Speak to everyone?",
    };
    let line = |text: &str, ink, bold| {
        row(
            width,
            vec![(
                3,
                trim_cells(&safe(text), width.saturating_sub(6)),
                style(ink, PANEL, bold),
            )],
        )
    };
    let mut lines = vec![
        row(
            width,
            vec![
                (
                    3,
                    trim_cells(title, width.saturating_sub(11)),
                    style(if review { WARNING } else { INFO }, PANEL, true),
                ),
                (
                    width.saturating_sub(6),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
        line("", TEXT, false),
    ];
    let mut cursor = None;
    let mut options = Vec::new();
    let submit = hint(app, "dialog.select.submit");
    let help = if state.screen == Screen::Speech {
        let (visible, (col, y)) = state.speech.view(width.saturating_sub(6), page);
        cursor = Some((3 + col, 2 + y));
        lines.extend(visible.iter().map(|text| line(text, TEXT, false)));
        format!("{submit} review · esc cancel")
    } else {
        let body = body(app, width);
        let max = body.len().saturating_sub(page);
        let top = state.scroll.unwrap_or(max).min(max);
        lines.extend(
            body.into_iter()
                .skip(top)
                .take(page)
                .map(|(text, ink, bold)| line(&text, ink, bold)),
        );
        let arrows = format!(
            "{}{}",
            hint(app, "dialog.select.prev"),
            hint(app, "dialog.select.next")
        );
        if review && width < 54 && max > 0 {
            format!(
                "{arrows} choose · {submit} confirm · {}/{max_p}",
                top + 1,
                max_p = max + 1
            )
        } else if review && width < 54 {
            format!("{arrows} choose · {submit} confirm")
        } else if review {
            format!(
                "{arrows} choose · {submit} confirm · {}/{} read",
                hint(app, "dialog.select.page_up"),
                hint(app, "dialog.select.page_down")
            )
        } else if max == 0 {
            "esc back".into()
        } else if width < 54 {
            format!("{arrows} scroll · {}/{}", top + 1, max + 1)
        } else {
            format!(
                "{arrows} scroll · {} latest · esc back   {top}/{max}",
                hint(app, "dialog.select.end")
            )
        }
    };
    lines.resize_with(page + 2, || line("", TEXT, false));
    if review {
        for (index, label) in ["Cancel", "Speak"].into_iter().enumerate() {
            let selected = index == state.selected;
            options.push((lines.len(), index));
            lines.push(line(
                &format!("{} {label}", if selected { "▌" } else { " " }),
                if selected { INFO } else { TEXT },
                selected,
            ));
        }
    }
    if !app.online {
        lines.push(line("Offline · last known state", WARNING, false));
    } else if let Some(error) = state.read_error.as_ref().or(state.feedback.as_ref()) {
        lines.push(line(error, ERROR, false));
    } else {
        lines.push(line("", SUBDUED, false));
    }
    lines.push(line(&help, SUBDUED, false));
    lines.truncate(height);
    let panel = Panel {
        x: 0,
        y: 0,
        width,
        lines,
        cursor,
    }
    .centered(size);
    CompactPanel {
        panel,
        options,
        close_row: 0,
    }
}
