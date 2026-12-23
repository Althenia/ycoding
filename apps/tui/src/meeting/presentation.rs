use super::{Item, MODES, Op, Screen, State, TranscriptView, label};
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
        return vec![Start, Refresh, Join, Source, Mic, Recent];
    }
    let mut rows = vec![Chat, Transcript, Notes];
    if state.phase() == "ready" {
        rows.push(Leave);
    } else if state.active() {
        rows.extend([Mode, Enable, Mute, Pause, Interrupt, Speak, Leave]);
    } else {
        rows.push(Start);
    }
    rows.extend([Ask, Activity, Refresh]);
    if !state.active() {
        rows.push(Join);
    }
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
        Item::Mute if state.paused() => ("Unmute", "Paused".into(), WARNING, None),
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
        Item::Join => ("Join a Meet link", String::new(), INFO, None),
        Item::Source => ("Source", crate::controls::capture_summary(app), TEXT, None),
        Item::Mic => (
            "Microphone",
            if crate::controls::capture_defaults(app).1 {
                "On".into()
            } else {
                "Off".into()
            },
            TEXT,
            None,
        ),
        Item::Pause if state.paused() => ("Resume", "Paused".into(), WARNING, None),
        Item::Pause => ("Pause", "Capturing".into(), TEXT, None),
        Item::Ask => ("Ask about this meeting", "Private chat".into(), INFO, None),
        Item::Recent => ("Recent meetings", "Recaps".into(), INFO, None),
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
            Op::Join => "Joining the Meet…",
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
            Screen::Speech | Screen::Review | Screen::Activity | Screen::Link | Screen::Ask
        )
    {
        return document(app, size);
    }
    let title = if state.room["meeting_id"].is_null() {
        "New meeting".into()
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
        Item::Join => "Uses your saved audio source and microphone".to_owned(),
        Item::Source | Item::Mic => "Saved on this machine for the next join".to_owned(),
        Item::Pause => "Pause or resume capture".to_owned(),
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
    let mut footer = vec![
        if width < 42 {
            format!("{arrows} · {submit} · esc")
        } else {
            format!("{arrows} move · {submit} select · esc back")
        },
        trim_cells(&safe(&notice), footer_width),
        trim_cells(&safe(&help), footer_width),
    ];
    if !state.room["meeting_id"].is_null() && width >= 60 {
        footer.push(trim_cells(&safe(&status(state)), footer_width));
    }
    dialog::compact_panel(&title, &options, selected, "", &footer, size)
}

/// Connection, position and level as far as the client holds them.
fn status(state: &State) -> String {
    let heard = state.notes["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|segment| segment["start_ms"].as_u64())
        .chain(state.room["partial_start_ms"].as_u64())
        .max()
        .map_or_else(
            || "Elapsed not reported".to_owned(),
            |ms| format!("Heard to {}:{:02}", ms / 60_000, ms / 1_000 % 60),
        );
    let link = if state.is_disconnected() {
        "Reconnecting… · "
    } else if state.paused() {
        "Paused · "
    } else {
        ""
    };
    format!("{link}{heard} · Level not reported")
}

fn source_label(source: Option<&str>) -> Option<&'static str> {
    match source {
        Some("remote") => Some("Remote / Meet tab"),
        Some("microphone") => Some("You / microphone"),
        Some("chat") => Some("Google Meet chat"),
        Some("system") => Some("System audio"),
        Some("gap") => Some("Connection"),
        _ => None,
    }
}

fn capture_label(room: &serde_json::Value) -> String {
    let source = match field(room, "source") {
        Some("meet-tab") => "Meet tab",
        Some("system") => "System audio",
        Some("microphone") => "Microphone",
        _ => "Source not reported",
    };
    let mic = match room["include_mic"].as_bool() {
        Some(true) => "Mic on",
        Some(false) => "Mic off",
        None => "Mic not reported",
    };
    format!("{source} · {mic}")
}

fn segment_channels<'a>(
    segment: &'a serde_json::Value,
    live_translate: bool,
    view: TranscriptView,
    language: Option<&str>,
) -> (Option<&'a str>, Option<&'a str>) {
    let speech = matches!(
        field(segment, "source"),
        Some("remote" | "microphone" | "system")
    ) && field(segment, "text").is_some_and(|t| !t.trim().is_empty());
    if !speech {
        return (field(segment, "text"), None);
    }
    let original = field(segment, "original_text").filter(|t| !t.trim().is_empty());
    let translated = field(segment, "translated_text").filter(|t| !t.trim().is_empty());
    let (original, translated) = if original.is_some() || translated.is_some() {
        (original, translated)
    } else {
        let single_stream = match (field(segment, "provider"), field(segment, "model")) {
            (Some("google"), Some("gemini-4-live-translate")) => true,
            (None, None) => live_translate,
            _ => false,
        };
        if single_stream {
            (None, field(segment, "text"))
        } else {
            (field(segment, "text"), None)
        }
    };
    let other_language = language.is_some_and(|wanted| {
        field(segment, "target_language").and_then(|tag| tag.split('-').next()) != Some(wanted)
    });
    let translated = translated.filter(|_| !other_language || original.is_none());
    match view {
        TranscriptView::Both => (original, translated),
        TranscriptView::Original => (original, None),
        TranscriptView::Translated if language.is_some() && translated.is_none() => {
            (original, None)
        }
        TranscriptView::Translated => (None, translated),
    }
}

fn segment_meta_parts(segment: &serde_json::Value) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(source) = source_label(field(segment, "source")) {
        parts.push(source.to_owned());
    }
    if let Some(id) = field(segment, "id") {
        parts.push(id.to_owned());
    }
    if let Some(ms) = segment["start_ms"].as_u64() {
        parts.push(format!("{}:{:02}", ms / 60_000, ms / 1_000 % 60));
    }
    if let Some(lang) = field(segment, "target_language").filter(|l| !l.trim().is_empty()) {
        parts.push(lang.to_owned());
    }
    parts
}

fn segment_meta_lines(segment: &serde_json::Value, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for part in segment_meta_parts(segment) {
        let part_lines = terminal::wrap(&part, width);
        if part_lines.len() > 1 {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            lines.extend(part_lines);
            continue;
        }
        let piece = &part_lines[0];
        let piece_width = cell_width(piece);
        if current.is_empty() {
            current.push_str(piece);
            used = piece_width;
        } else if used + 3 + piece_width <= width {
            current.push_str(" · ");
            current.push_str(piece);
            used += 3 + piece_width;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(piece);
            used = piece_width;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

pub(super) fn segment_lines(
    segment: &serde_json::Value,
    width: usize,
    live_translate: bool,
    view: TranscriptView,
    language: Option<&str>,
) -> usize {
    let (original, translated) = segment_channels(segment, live_translate, view, language);
    if original.is_none() && translated.is_none() {
        return 0;
    }
    let meta = segment_meta_lines(segment, width).len();
    let both = original.is_some() && translated.is_some();
    let orig_lines = original.map_or(0, |text| {
        if both {
            terminal::wrap(&format!("Original · {text}"), width).len()
        } else {
            terminal::wrap(text, width).len()
        }
    });
    let trans_lines = translated.map_or(0, |text| {
        if both {
            terminal::wrap(&format!("Translated · {text}"), width).len()
        } else {
            terminal::wrap(text, width).len()
        }
    });
    meta + orig_lines + trans_lines
}

fn ended_without_speech(state: &State) -> bool {
    field(&state.room, "phase") == Some("left")
        && state.notes["meeting_id"] == state.room["meeting_id"]
        && state.notes["segments"]
            .as_array()
            .is_some_and(Vec::is_empty)
}

fn no_speech() -> [(&'static str, Color, bool); 3] {
    [
        ("Meeting ended", INFO, true),
        ("No speech detected", TEXT, true),
        (
            "No transcript was created. Check the audio source in Meeting defaults before the next call.",
            SUBDUED,
            false,
        ),
    ]
}

/// The transcript column and the live notes column when a meeting transcript has room for both.
fn columns(screen: Screen, width: usize) -> Option<(usize, usize)> {
    (screen == Screen::Transcript && width >= 90).then(|| (width * 3 / 5, width - width * 3 / 5))
}

fn body(app: &App, screen: Screen, width: usize) -> Vec<(String, Color, bool)> {
    let state = &app.meeting;
    let mut lines = Vec::new();
    let mut add = |text: &str, ink: Color, bold: bool| {
        for piece in terminal::wrap(text, width.saturating_sub(6)) {
            lines.push((piece, ink, bold));
        }
    };
    if screen == Screen::Review {
        add(&state.speech.text(), TEXT, false);
    } else if screen == Screen::Activity {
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
        add(&format!("Capture · {}", capture_label(room)), TEXT, false);
        add(
            if state.paused() {
                "Paused"
            } else if state.is_disconnected() {
                "Disconnected"
            } else if room["muted"] == true {
                "Playback muted"
            } else if room["speaking"] == true {
                "Speaking"
            } else {
                "Not speaking"
            },
            TEXT,
            false,
        );
        if state.phase() == "listening" && !state.paused() && !state.is_disconnected() {
            add(
                if state.has_audio() {
                    "Audio · Speech detected"
                } else {
                    "Audio · Waiting for speech"
                },
                if state.has_audio() { SUCCESS } else { SUBDUED },
                false,
            );
        }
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
    } else if screen == Screen::Transcript {
        if ended_without_speech(state) {
            for (text, ink, bold) in no_speech() {
                add(text, ink, bold);
            }
        }
        let live_translate = state.live_translate_active();
        for segment in state.notes["segments"].as_array().into_iter().flatten() {
            let (original, translated) = segment_channels(
                segment,
                live_translate,
                state.transcript_view,
                state.language,
            );
            if original.is_some() || translated.is_some() {
                for meta in segment_meta_lines(segment, width.saturating_sub(6)) {
                    add(&meta, SUBDUED, false);
                }
                let both = original.is_some() && translated.is_some();
                if let Some(text) = original {
                    if both {
                        add(&format!("Original · {text}"), TEXT, false);
                    } else {
                        add(text, TEXT, false);
                    }
                }
                if let Some(text) = translated {
                    if both {
                        add(&format!("Translated · {text}"), INFO, false);
                    } else {
                        add(text, TEXT, false);
                    }
                }
            }
        }
        if let Some(text) = state.live_partial() {
            add("Live", INFO, true);
            add(text, SUBDUED, false);
        }
    } else {
        let notes = &state.notes;
        if ended_without_speech(state) {
            for (text, ink, bold) in no_speech() {
                add(text, ink, bold);
            }
        }
        if screen == Screen::Notes {
            if let Some(summary) = field(notes, "summary") {
                add("Summary", INFO, true);
                add(summary, TEXT, false);
            }
            if let Some(plan) = field(notes, "plan") {
                add("Plan", INFO, true);
                add(plan, TEXT, false);
            }
        }
        let lists: &[(&str, &str)] = if screen == Screen::Actions {
            &[("Findings", "findings"), ("Proposed actions", "proposals")]
        } else {
            &[]
        };
        for &(heading, key) in lists {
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
        let empty = match screen {
            Screen::Notes => "No summary yet",
            Screen::Actions => "No actions yet",
            _ => "No transcript yet",
        };
        lines.push((empty.into(), SUBDUED, false));
    }
    lines
}

pub(super) fn range(app: &App, size: (usize, usize)) -> (usize, usize) {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let page = height
        .saturating_sub(if state.screen == Screen::Review { 6 } else { 4 })
        .max(1);
    let shown = columns(state.screen, width).map_or(width, |split| split.0);
    (
        page,
        body(app, state.screen, shown).len().saturating_sub(page),
    )
}

/// The private chat's reply to its newest prompt.
fn answer(app: &App) -> Option<String> {
    if !super::attached(app) {
        return None;
    }
    let messages = &app.transcript.messages;
    let asked = messages
        .iter()
        .rposition(|message| message["type"] == "user")?;
    let text = messages[asked..]
        .iter()
        .filter(|message| message["type"] == "assistant")
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

fn document(app: &App, size: (usize, usize)) -> CompactPanel {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let review = state.screen == Screen::Review;
    let page = height.saturating_sub(if review { 6 } else { 4 }).max(1);
    let title = match state.screen {
        Screen::Activity => "Activity".to_owned(),
        Screen::Transcript => format!(
            "[Transcript] Summary Actions · {}",
            state.transcript_view.label()
        ),
        Screen::Notes => "Transcript [Summary] Actions".to_owned(),
        Screen::Actions => "Transcript Summary [Actions]".to_owned(),
        Screen::Ask => "Ask about this meeting".to_owned(),
        Screen::Speech => "Public speech · type a draft".to_owned(),
        Screen::Link => "Meet link or code".to_owned(),
        _ => "Speak to everyone?".to_owned(),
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
                    trim_cells(&title, width.saturating_sub(11)),
                    style(if review { WARNING } else { INFO }, PANEL, true),
                ),
                (
                    width.saturating_sub(6),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
        line(
            &if state.reading() {
                status(state)
            } else {
                String::new()
            },
            SUBDUED,
            false,
        ),
    ];
    let mut cursor = None;
    let mut options = Vec::new();
    let submit = hint(app, "dialog.select.submit");
    let help = if matches!(state.screen, Screen::Speech | Screen::Link | Screen::Ask) {
        let linking = state.screen == Screen::Link;
        let asking = state.screen == Screen::Ask;
        let input = if linking {
            &state.link
        } else if asking {
            &state.ask
        } else {
            &state.speech
        };
        let (visible, (col, y)) = input.view(width.saturating_sub(6), page);
        cursor = Some((3 + col, 2 + y));
        lines.extend(visible.iter().map(|text| line(text, TEXT, false)));
        if asking {
            if let Some(answer) = answer(app) {
                lines.push(line("", TEXT, false));
                let room = page.saturating_sub(visible.len() + 1);
                let wrapped = terminal::wrap(&answer, width.saturating_sub(6));
                lines.extend(
                    wrapped
                        .iter()
                        .skip(wrapped.len().saturating_sub(room))
                        .map(|text| line(text, TEXT, false)),
                );
            }
            format!("{submit} ask · esc back")
        } else if linking {
            format!("{submit} join · esc cancel")
        } else {
            format!("{submit} review · esc cancel")
        }
    } else {
        let split = columns(state.screen, width);
        let body = body(app, state.screen, split.map_or(width, |split| split.0));
        let max = body.len().saturating_sub(page);
        let top = state.scroll.unwrap_or(max).min(max);
        if let Some((left, right)) = split {
            let mut notes = vec![("LIVE NOTES".to_owned(), INFO, true)];
            notes.extend(self::body(app, Screen::Notes, right));
            notes.extend(self::body(app, Screen::Actions, right));
            let mut spoken = body.into_iter().skip(top);
            let mut noted = notes.into_iter();
            for _ in 0..page {
                let cell = |part: Option<(String, Color, bool)>, x: usize, room: usize| {
                    let (text, ink, bold) = part.unwrap_or((String::new(), TEXT, false));
                    (x, trim_cells(&safe(&text), room), style(ink, PANEL, bold))
                };
                lines.push(row(
                    width,
                    vec![
                        cell(spoken.next(), 3, left.saturating_sub(6)),
                        (left, "│".into(), style(SUBDUED, PANEL, false)),
                        cell(noted.next(), left + 3, right.saturating_sub(6)),
                    ],
                ));
            }
        } else {
            lines.extend(
                body.into_iter()
                    .skip(top)
                    .take(page)
                    .map(|(text, ink, bold)| line(&text, ink, bold)),
            );
        }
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
        } else if state.screen == Screen::Transcript && max == 0 {
            "tab/c view · esc back".into()
        } else if state.screen == Screen::Transcript && width < 54 {
            format!("c view · {arrows} {}/{}", top + 1, max + 1)
        } else if state.screen == Screen::Transcript {
            format!(
                "tab/c view · {arrows} scroll · {} latest · esc back   {top}/{max}",
                hint(app, "dialog.select.end")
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
