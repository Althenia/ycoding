use super::{Edit, Item, MODES, Op, Screen, State, TranscriptView, label};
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
        let mut rows = vec![
            Start,
            Source,
            Mic,
            Join,
            Engineering,
            Import,
            Passive,
            Recent,
            Search,
            Refresh,
        ];
        rows.extend((0..state.history.as_ref().map_or(0, Vec::len)).map(Past));
        return rows;
    }
    let mut rows = vec![Chat, Transcript, Notes];
    if state.capture() {
        if state.phase() == "ready" || state.active() {
            rows.extend([Pause, Leave]);
        } else {
            rows.push(Start);
        }
        rows.extend([Ask, Activity, Refresh]);
        return rows;
    }
    if let Some(status) = state.capture_state() {
        if status == "pending" {
            rows.push(Share);
        } else if state.retry_capture() || state.phase() == "listening" {
            rows.push(Pause);
        }
        if state.phase() != "leaving" {
            rows.extend([Leave, Source, Mic]);
        }
        if state.phase() == "ready" {
            rows.push(Join);
        }
        rows.extend([Ask, Activity, Refresh]);
        return rows;
    }
    if state.phase() == "ready" {
        rows.extend([Start, Source, Mic, Leave]);
    } else if state.active() && state.live_translate_active() {
        rows.extend([Mute, Interrupt, Leave]);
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

pub(crate) fn full_home(size: (usize, usize)) -> bool {
    size.0 >= 40 && size.1 >= 14
}

fn ribbon(width: usize, rows: usize, tick: usize) -> Vec<String> {
    let mut dots = vec![vec![0u8; width]; rows];
    let bits = [[1, 2, 4, 64], [8, 16, 32, 128]];
    let phase = (tick % 64) as f64 * std::f64::consts::TAU / 64.;
    for col in 0..width * 2 {
        let x = col as f64 / (2 * width) as f64;
        let envelope = (std::f64::consts::PI * x).sin().powi(2);
        for strand in 0..9 {
            let offset = (strand as f64 - 4.) / 4.;
            let wave = (x * 15. + phase + offset * 1.7).sin() * 0.7
                + (x * 22. - phase + offset).cos() * 0.3;
            let y = ((1. + wave * envelope) * (rows * 4 - 1) as f64 * 0.5) as usize;
            dots[y / 4][col / 2] |= bits[col % 2][y % 4];
        }
    }
    dots.into_iter()
        .map(|row| {
            row.into_iter()
                .map(|mask| {
                    if mask == 0 {
                        ' '
                    } else {
                        char::from_u32(0x2800 + u32::from(mask)).unwrap()
                    }
                })
                .collect()
        })
        .collect()
}

struct Home {
    panel: Panel,
    hits: Vec<(usize, std::ops::Range<usize>, Item)>,
    selected: Item,
}

impl Home {
    fn center(&mut self, y: usize, text: &str, ink: Color, bold: bool) {
        let width = self.panel.width;
        let text = trim_cells(text, width.saturating_sub(2));
        let x = (width - cell_width(&text)) / 2;
        self.panel.lines[y] = row(width, vec![(x, text, style(ink, PANEL, bold))]);
    }

    fn actions(&mut self, y: usize, entries: &[(Item, &str)], gap: usize) {
        let width = self.panel.width;
        let used = entries
            .iter()
            .map(|(_, text)| cell_width(text) + 2)
            .sum::<usize>()
            + (entries.len() - 1) * gap;
        let mut x = width.saturating_sub(used) / 2;
        let cells = entries
            .iter()
            .map(|(item, text)| {
                let selected = self.selected == *item;
                let mark = if selected { "▌" } else { " " };
                let end = x + cell_width(text) + 2;
                self.hits.push((y, x..end, *item));
                let ink = if selected { SUCCESS } else { TEXT };
                let cell = (
                    x,
                    format!("{mark} {text}"),
                    style(
                        ink,
                        if selected { dialog::SELECTED } else { PANEL },
                        selected,
                    ),
                );
                x = end + gap;
                cell
            })
            .collect();
        self.panel.lines[y] = row(width, cells);
    }
}

fn home(app: &App, size: (usize, usize)) -> Home {
    use Item::*;
    let state = &app.meeting;
    let (x, y, width, height) = dialog::page_geometry(size);
    let choices = items(state);
    let selected = choices.get(state.selected).copied().unwrap_or(Start);
    let panel = Panel {
        x,
        y,
        width,
        lines: vec![row(width, vec![]); height],
        cursor: None,
    };
    let mut page = Home {
        panel,
        hits: Vec::new(),
        selected,
    };
    let roomy = height >= 26;
    let pad = usize::from(roomy);
    let waves = if roomy {
        7
    } else if height >= 17 {
        4
    } else {
        1
    };
    let tick = if app.settings.animations() && !app.transcript.still {
        crate::ink::step(app.presentation_time())
    } else {
        0
    };
    for (at, text) in ribbon(width.saturating_sub(4).min(76), waves, tick)
        .into_iter()
        .enumerate()
    {
        page.center(
            at + pad,
            &text,
            if at * 2 < waves { INFO } else { SUCCESS },
            false,
        );
    }
    let mut at = waves + 2 * pad;
    page.center(at, "New meeting", TEXT, true);
    at += 1 + pad;
    let (source, mic) = crate::controls::capture_defaults(app);
    let source = if source == "system-audio" {
        "System audio"
    } else {
        "Meet tab"
    };
    let mic = if mic { "Mic on" } else { "Mic off" };
    let link = if width < 41 || width < 46 && source == "System audio" {
        "Add link"
    } else {
        "Add Meet link"
    };
    page.actions(
        at,
        &[(Source, source), (Mic, mic), (Join, link)],
        if width >= 54 { 5 } else { 1 },
    );
    at += 1 + pad;
    let ready = app.capabilities.meeting_ready();
    page.actions(
        at,
        &[(
            Start,
            if ready {
                "Start recording"
            } else {
                "Start recording [disabled]"
            },
        )],
        0,
    );
    at += 1 + pad;
    page.center(at, &app.capabilities.meeting_short(), SUBDUED, false);
    at += 1;
    let message = if !ready {
        app.capabilities.meeting_issue()
    } else if !app.online {
        "Offline · controls unavailable".into()
    } else if state.feedback.is_some() || state.read_error.is_some() || state.writing() {
        notice(app, selected)
    } else {
        "Audio starts only after you share the source.".into()
    };
    for text in terminal::wrap_words(&safe(&message), width.saturating_sub(4))
        .into_iter()
        .take(height.saturating_sub(at + 5 + 2 * pad))
    {
        page.center(at, &text, if ready { SUBDUED } else { WARNING }, false);
        at += 1;
    }
    if !ready && at + 5 + 2 * pad < height {
        let provider = app
            .capabilities
            .meeting_provider
            .as_deref()
            .unwrap_or("google");
        page.center(
            at,
            &format!("Set meeting.enable and meeting.{provider}.profile in ycoding.json"),
            SUBDUED,
            false,
        );
        at += 1;
    }
    at += pad * 2;
    if at + 3 < height {
        let reader = if width >= 38 {
            "e Engineering"
        } else {
            "e Review"
        };
        page.actions(
            at,
            &[
                (Engineering, reader),
                (Import, "i Import"),
                (Passive, "p Passive"),
            ],
            if width >= 42 { 3 } else { 1 },
        );
        at += 1;
    }
    let span = width.saturating_sub(2).min(92);
    let left = (width - span) / 2;
    let gap = (span.saturating_sub(35) / 2).max(1);
    page.actions(
        at,
        &[
            (Recent, "Recent meetings"),
            (Search, "Search"),
            (Refresh, "Refresh"),
        ],
        gap,
    );
    at += 1;
    if state.searching {
        let (rows, (col, _)) = state.search.view(span.saturating_sub(10), 1);
        page.panel.lines[at] = row(
            width,
            vec![
                (left, "Search: ".into(), style(INFO, PANEL, true)),
                (
                    left + 8,
                    rows.into_iter().next().unwrap_or_default(),
                    style(TEXT, PANEL, false),
                ),
            ],
        );
        page.panel.cursor = Some((x + left + 8 + col, y + at));
        at += 1;
    } else if !state.search.text().is_empty() {
        page.center(
            at,
            &format!("Search: {}", safe(&state.search.text())),
            INFO,
            false,
        );
        at += 1;
    }
    let rows = state.history.as_deref().unwrap_or_default();
    let notice = if let Some(error) = state.history_error.as_ref() {
        Some(safe(error))
    } else if state.pending == Some(Op::List) {
        Some("Reading meetings…".into())
    } else if rows.is_empty() && state.history.is_some() {
        Some(
            if state.search.text().is_empty() {
                "No recent meetings"
            } else {
                "No matching meetings"
            }
            .into(),
        )
    } else {
        None
    };
    if let Some(message) = notice {
        page.center(at, &message, SUBDUED, false);
    } else {
        let step = if roomy { 3 } else { 1 };
        let slots = height.saturating_sub(at + 1) / step;
        let first = match selected {
            Past(index) => (index + 1).saturating_sub(slots),
            _ => 0,
        };
        for (i, item) in rows.iter().enumerate().skip(first).take(slots) {
            if roomy {
                page.panel.lines[at] = row(
                    width,
                    vec![(
                        left,
                        "─".repeat(span),
                        style(crate::chrome::SEPARATOR, PANEL, false),
                    )],
                );
                at += 1;
            }
            let title = safe(field(item, "title").unwrap_or("Untitled meeting"));
            let date = field(item, "created_at")
                .or_else(|| field(item, "updated_at"))
                .map(|s| {
                    safe(s)
                        .chars()
                        .take(if span < 56 { 10 } else { 16 })
                        .collect::<String>()
                        .replace('T', " ")
                })
                .unwrap_or_else(|| "—".into());
            let elapsed = item["elapsed_ms"]
                .as_u64()
                .map(|ms| format!("{:02}:{:02}", ms / 60_000, ms / 1000 % 60))
                .unwrap_or_else(|| "—".into());
            let stamp = format!("{date}  {elapsed}  ›");
            let is_selected = selected == Past(i);
            let prefix = if is_selected {
                "▌ "
            } else if span > 54 {
                "▂▅▇▃▅▂  "
            } else {
                "  "
            };
            let end = left + span;
            let stamp_x = end.saturating_sub(cell_width(&stamp));
            page.panel.lines[at] = row(
                width,
                vec![
                    (left, prefix.into(), style(SUCCESS, PANEL, true)),
                    (
                        left + cell_width(prefix),
                        trim_cells(
                            &title,
                            stamp_x.saturating_sub(left + cell_width(prefix) + 1),
                        ),
                        style(if is_selected { SUCCESS } else { TEXT }, PANEL, true),
                    ),
                    (stamp_x, stamp, style(SUBDUED, PANEL, false)),
                ],
            );
            page.hits.push((at, left..end, Past(i)));
            at += if roomy { 2 } else { 1 };
        }
    }
    page.center(
        height - 1,
        if state.searching {
            "Enter search · Esc clear"
        } else {
            "↑↓ select · Enter open · / search · Esc back"
        },
        SUBDUED,
        false,
    );
    page
}

pub(super) fn home_hit(app: &App, size: (usize, usize), row: usize, col: usize) -> Option<Item> {
    let home = home(app, size);
    let x = col.checked_sub(home.panel.x)?;
    let y = row.checked_sub(home.panel.y)?;
    home.hits
        .into_iter()
        .find_map(|(at, range, item)| (at == y && range.contains(&x)).then_some(item))
}

pub(super) fn usable(size: (usize, usize)) -> bool {
    size.0 >= 28 && size.1 >= 10
}

fn model_name(model: &serde_json::Value) -> Option<String> {
    let mut text = crate::chrome::model_id_label(field(model, "providerID")?, field(model, "id")?);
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
                    "Start recording",
                    app.capabilities.meeting_short(),
                    SUCCESS,
                    None,
                )
            } else {
                (
                    "Start recording [disabled]",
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
        Item::Leave if state.capture() || state.capture_state().is_some() => {
            ("Stop", "Keep recap".into(), ERROR, None)
        }
        Item::Leave => ("Leave meeting", "Keep chat".into(), ERROR, None),
        Item::Refresh => ("Refresh", String::new(), SUBDUED, None),
        Item::Join => ("Join a Meet link", String::new(), INFO, None),
        Item::Share => (
            if width < 38 {
                "Share here"
            } else {
                "Share on this computer"
            },
            String::new(),
            INFO,
            None,
        ),
        Item::Source if state.capture_state().is_some() => {
            ("Switch source", capture_source(room).into(), TEXT, None)
        }
        Item::Source => ("Source", crate::controls::capture_summary(app), TEXT, None),
        Item::Mic => (
            "Microphone",
            if super::audio_choice(app).1 {
                "On".into()
            } else {
                "Off".into()
            },
            TEXT,
            None,
        ),
        Item::Pause if state.retry_capture() => {
            ("Retry", "Share audio again".into(), WARNING, None)
        }
        Item::Pause if state.paused() => ("Resume", "Paused".into(), WARNING, None),
        Item::Pause if state.phase() == "ready" => (
            "Pause",
            "Press Start on the capture page".into(),
            WARNING,
            None,
        ),
        Item::Pause => ("Pause", "Listening".into(), TEXT, None),
        Item::Ask => ("Ask about this meeting", "Read only".into(), INFO, None),
        Item::Engineering => ("Engineering review", "e".into(), INFO, None),
        Item::Import => ("Import recording", "i".into(), INFO, None),
        Item::Passive => ("Passive recording", "p".into(), INFO, None),
        Item::Recent => ("Recent meetings", "Recaps".into(), INFO, None),
        Item::Search => ("Search", state.search.text(), INFO, None),
        Item::Past(i) => (
            field(&state.history.as_ref().unwrap()[i], "title").unwrap_or("Untitled meeting"),
            String::new(),
            TEXT,
            None,
        ),
    };
    let value = trim_cells(&safe(&value), width.saturating_sub(11 + cell_width(title)));
    CompactOption {
        title: safe(title),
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
            Op::Start => "Preparing meeting…",
            Op::Control if state.capture_state().is_some() => "Updating audio…",
            Op::Join => "Joining the Meet…",
            Op::Prompt => "Sending a private question…",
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
    if state.capture_state().is_some() && !state.capture() {
        return capture_label(&state.room);
    }
    if state.room["meeting_id"].is_null() {
        if !app.capabilities.loaded {
            return "Checking meeting readiness…".into();
        }
        if !app.capabilities.meeting_ready() {
            return String::new();
        }
        return "Start requests local permission. A Meet link is optional.".into();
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
    if let Some(reader) = &app.meeting.reader
        && usable(size)
    {
        return reader.panel(app, size);
    }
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
    if state.home() && full_home(size) {
        return CompactPanel {
            panel: home(app, size).panel,
            options: Vec::new(),
            close_row: 0,
        };
    }
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let title = if state.room["meeting_id"].is_null() {
        "New meeting".into()
    } else if let Some(status) = state.capture_status() {
        if width < 48 {
            status.to_owned()
        } else {
            format!("Meeting · {status}")
        }
    } else if state.capture() {
        format!("Meeting capture · {}", state.phase())
    } else {
        format!("Google Meet · {}", state.phase())
    };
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
            "Choose a source, then approve sharing on the runtime computer".to_owned()
        }
        Item::Start => {
            format!("Set meeting.enable and meeting.{meeting_provider}.profile in ycoding.json")
        }
        Item::Activity => "Connection, playback and private work".to_owned(),
        Item::Ask => "Read only · Add chat text on the capture page with consent".to_owned(),
        Item::Mute => "Mute stops playback, not capture · leave to stop capture".to_owned(),
        Item::Interrupt => "Stop playback · private work continues".to_owned(),
        Item::Mode => "Select to cycle · Listen and Private never speak".to_owned(),
        Item::Enable => "Toggle speech · review public text separately".to_owned(),
        Item::Chat => "Private engineering Session · work continues after leaving".to_owned(),
        Item::Notes => "Summary, decisions and proposed actions · read only".to_owned(),
        Item::Speak => "Review public text · never include secrets".to_owned(),
        Item::Join => "Join with the selected source and microphone".to_owned(),
        Item::Share => "Approve sharing on the runtime computer".to_owned(),
        Item::Source | Item::Mic if state.capture_state().is_some() => {
            "Changing audio requires fresh permission on this computer".to_owned()
        }
        Item::Source | Item::Mic => "Saved on this machine for the next join".to_owned(),
        Item::Pause if state.retry_capture() => {
            "Retry the same meeting, then share audio again".to_owned()
        }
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
            Item::Start => "No link needed".to_owned(),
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

fn capture_source(room: &serde_json::Value) -> &'static str {
    match field(room, "source") {
        Some("meet-tab") => "Meet tab",
        Some("system" | "system-audio") => "System audio",
        Some("microphone") => "Microphone",
        _ => "Source not reported",
    }
}

fn capture_label(room: &serde_json::Value) -> String {
    let source = capture_source(room);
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

pub(super) fn segment_meta_parts(segment: &serde_json::Value) -> Vec<String> {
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
        let part_lines = terminal::wrap_words(&part, width);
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

fn paragraphs(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|paragraph| {
            let lines = terminal::wrap_words(paragraph, width);
            if lines.is_empty() {
                vec![String::new()]
            } else {
                lines
            }
        })
        .collect()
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
            paragraphs(&format!("Original · {text}"), width).len()
        } else {
            paragraphs(text, width).len()
        }
    });
    let trans_lines = translated.map_or(0, |text| {
        if both {
            paragraphs(&format!("Translated · {text}"), width).len()
        } else {
            paragraphs(text, width).len()
        }
    });
    meta + orig_lines + trans_lines
}

pub(super) fn ended_without_speech(state: &State) -> bool {
    (state.past.is_some() || field(&state.room, "phase") == Some("left"))
        && field(&state.notes, "meeting_id") == state.id()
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

fn body(app: &App, screen: Screen, width: usize, beside: bool) -> Vec<(String, Color, bool)> {
    let state = &app.meeting;
    if screen == Screen::Review {
        return terminal::wrap(&state.speech.text(), width.saturating_sub(6))
            .into_iter()
            .map(|line| (line, TEXT, false))
            .collect();
    }
    let mut lines = Vec::new();
    let mut add = |text: &str, ink: Color, bold: bool| {
        for piece in paragraphs(text, width.saturating_sub(6)) {
            lines.push((piece, ink, bold));
        }
    };
    if screen == Screen::Activity {
        let room = &state.room;
        if let Some(status) = state.capture_status() {
            add(
                &format!("Audio · {status}"),
                if state.has_audio() { SUCCESS } else { SUBDUED },
                false,
            );
        } else if matches!(state.phase(), "listening" | "ready")
            && !state.paused()
            && !state.is_disconnected()
        {
            let heard = state.has_audio();
            add(
                if heard {
                    "Audio · Speech detected"
                } else {
                    "Audio · Waiting for speech"
                },
                if heard { SUCCESS } else { SUBDUED },
                false,
            );
        }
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
        add(
            if state.capture() || state.capture_state().is_some() {
                "MEETING CAPTURE"
            } else {
                "GOOGLE MEET"
            },
            INFO,
            true,
        );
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
        if state.capture() {
            add("Capture · Capture page", TEXT, false);
        } else {
            add(&format!("Capture · {}", capture_label(room)), TEXT, false);
        }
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
        for segment in state
            .segments()
            .iter()
            .filter(|segment| state.matches_segment(segment))
        {
            let (original, translated) = segment_channels(
                segment,
                live_translate,
                state.transcript_view,
                state.language,
            );
            if original.is_some() || translated.is_some() {
                for meta in segment_meta_lines(segment, width.saturating_sub(6)) {
                    let marked = state.marked(segment);
                    add(&meta, if marked { SUCCESS } else { SUBDUED }, marked);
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
        if !state.only_marks
            && state.filter.is_empty()
            && let Some(text) = state.live_partial()
        {
            add("Live", INFO, true);
            add(text, SUBDUED, false);
        }
    } else {
        let notes = &state.notes;
        if !beside && ended_without_speech(state) {
            for (text, ink, bold) in no_speech() {
                add(text, ink, bold);
            }
        }
        if screen == Screen::Notes {
            if let Some(record) = state.history.as_deref().and_then(|rows| {
                rows.iter()
                    .find(|row| field(row, "meeting_id") == state.id())
            }) && matches!(
                field(record, "status"),
                Some("error" | "interrupted" | "failed")
            ) {
                add(
                    "Finalization interrupted · retained evidence",
                    WARNING,
                    true,
                );
            }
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
                        .map(|id| {
                            state
                                .segments()
                                .iter()
                                .find(|seg| field(seg, "id") == Some(id))
                                .and_then(|s| s["start_ms"].as_u64())
                                .map_or_else(
                                    || id.to_owned(),
                                    |ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60),
                                )
                        })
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
            Screen::Transcript if !state.filter.is_empty() => "No matching lines",
            Screen::Transcript if state.only_marks => "No bookmarked lines yet",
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
        body(app, state.screen, shown, false)
            .len()
            .saturating_sub(page),
    )
}

pub(super) fn reader_width(size: (usize, usize)) -> usize {
    let (_, _, width, _) = dialog::compact_geometry(size);
    columns(Screen::Transcript, width)
        .map_or(width, |split| split.0)
        .saturating_sub(6)
}

pub(super) fn segment_position(state: &State, index: usize, size: (usize, usize)) -> usize {
    let width = reader_width(size);
    state
        .segments()
        .iter()
        .take(index)
        .filter(|seg| state.matches_segment(seg))
        .map(|seg| {
            segment_lines(
                seg,
                width,
                state.live_translate_active(),
                state.transcript_view,
                state.language,
            )
        })
        .sum()
}

pub(super) fn visible_segment(state: &State, size: (usize, usize)) -> Option<(String, String)> {
    let width = reader_width(size);
    let mut top = state.scroll.unwrap_or(usize::MAX);
    let mut last = None;
    for seg in state
        .segments()
        .iter()
        .filter(|seg| state.matches_segment(seg))
    {
        let count = segment_lines(
            seg,
            width,
            state.live_translate_active(),
            state.transcript_view,
            state.language,
        );
        if count == 0 {
            continue;
        }
        last = field(seg, "id");
        if top < count {
            break;
        }
        top -= count;
    }
    Some((state.id()?.into(), last?.into()))
}

fn document(app: &App, size: (usize, usize)) -> CompactPanel {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let review = state.screen == Screen::Review;
    let linking = state.screen == Screen::Link;
    let room = width.saturating_sub(6);
    let split_audience = linking && room < cell_width("Private Copilot · Speech off");
    let split_notice = linking && room < cell_width(super::PRIVATE_ONLY);
    let header = 2 + usize::from(split_audience);
    let footer = if review {
        4
    } else {
        2 + usize::from(split_notice)
    };
    let page = height.saturating_sub(header + footer).max(1);
    let title = match state.screen {
        Screen::Activity => "Activity".to_owned(),
        Screen::Transcript => format!(
            "[{}] Summary Actions · {}",
            if state.only_marks {
                "Bookmarks"
            } else {
                "Transcript"
            },
            state.transcript_view.label()
        ),
        Screen::Notes => "Transcript [Summary] Actions".to_owned(),
        Screen::Actions => "Transcript Summary [Actions]".to_owned(),
        Screen::Ask => "Ask about this meeting".to_owned(),
        Screen::Speech => "Public speech · type a draft".to_owned(),
        Screen::Link if width < 28 => "Meet link/code".to_owned(),
        Screen::Link => "Meet link or code".to_owned(),
        _ => "Speak to everyone?".to_owned(),
    };
    let line = |text: &str, ink, bold| {
        row(
            width,
            vec![(3, trim_cells(&safe(text), room), style(ink, PANEL, bold))],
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
                format!("{} · {}", state.title(), status(state))
            } else if split_audience {
                format!("Tab: {}", state.audience.label())
            } else if linking {
                format!("{} · Speech off", state.audience.label())
            } else {
                String::new()
            },
            SUBDUED,
            false,
        ),
    ];
    if split_audience {
        lines.push(line("Speech off", SUBDUED, false));
    }
    let mut cursor = None;
    let mut options = Vec::new();
    let submit = if linking {
        super::link_submit_hint(app).unwrap_or_default()
    } else {
        hint(app, "dialog.select.submit")
    };
    let help = if matches!(state.screen, Screen::Speech | Screen::Link | Screen::Ask) {
        let asking = state.screen == Screen::Ask;
        let input = if linking {
            &state.link
        } else if asking {
            &state.ask
        } else {
            &state.speech
        };
        let (visible, (col, y)) = input.view(room, page);
        cursor = Some((3 + col, header + y));
        lines.extend(visible.iter().map(|text| line(text, TEXT, false)));
        if asking {
            if !state.question.is_empty() {
                lines.push(line(&state.question, INFO, true));
                let matches = state.evidence();
                if matches.is_empty() {
                    let message = if state.pending == Some(Op::Intelligence) {
                        "Reading meeting evidence…"
                    } else {
                        "No matching speech or Meet chat in the loaded transcript."
                    };
                    lines.push(line(message, SUBDUED, false));
                }
                for index in matches {
                    if lines.len() >= page + 2 {
                        break;
                    }
                    let segment = &state.segments()[index];
                    let stamp = segment["start_ms"].as_u64().map_or_else(
                        || "Open transcript".to_string(),
                        |ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60),
                    );
                    let source = source_label(field(segment, "source")).unwrap_or("Transcript");
                    options.push((lines.len(), index));
                    lines.push(line(&format!("{stamp} · {source}"), SUCCESS, true));
                    for quote in terminal::wrap_words(
                        field(segment, "text").unwrap_or_default(),
                        width.saturating_sub(6),
                    )
                    .into_iter()
                    .take(3)
                    {
                        lines.push(line(&quote, TEXT, false));
                    }
                }
            }
            format!("{submit} ask · click time or Enter again to open · esc back")
        } else if linking && submit.is_empty() {
            if split_audience {
                "esc cancel".into()
            } else {
                "Tab audience · esc cancel".into()
            }
        } else if linking {
            let join = format!("{submit} join");
            if split_audience {
                join
            } else {
                let main = format!("Tab audience · {join}");
                if cell_width(&main) + cell_width(" · esc cancel") <= room {
                    format!("{main} · esc cancel")
                } else if cell_width(&main) <= room {
                    main
                } else {
                    format!("Tab · {join}")
                }
            }
        } else {
            format!("{submit} review · esc cancel")
        }
    } else {
        let split = columns(state.screen, width);
        let body = body(
            app,
            state.screen,
            split.map_or(width, |split| split.0),
            false,
        );
        let max = body.len().saturating_sub(page);
        let top = state.scroll.unwrap_or(max).min(max);
        if let Some((left, right)) = split {
            let mut notes = vec![("LIVE NOTES".to_owned(), INFO, true)];
            notes.extend(self::body(app, Screen::Notes, right, true));
            notes.extend(self::body(app, Screen::Actions, right, true));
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
        } else if state.screen == Screen::Transcript && ended_without_speech(state) {
            if width < 54 {
                "n new · a audio · esc back".into()
            } else {
                "n new meeting · a audio sources · esc back".into()
            }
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
    lines.resize_with(page + header, || line("", TEXT, false));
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
    if let Some(edit) = state.editing {
        if edit == Edit::Export {
            lines.push(line("1  Summary and next steps", INFO, true));
            lines.push(line("2  Full transcript · Esc cancel", INFO, true));
        } else {
            let label = if edit == Edit::Rename {
                "Rename: "
            } else {
                "Search: "
            };
            let (rows, (col, _)) = state.input.view(width.saturating_sub(15), 1);
            lines.push(line(
                &format!(
                    "{label}{}",
                    rows.first().map(String::as_str).unwrap_or_default()
                ),
                TEXT,
                true,
            ));
            cursor = Some((3 + cell_width(label) + col, page + 2));
            lines.push(line(
                state
                    .feedback
                    .as_deref()
                    .unwrap_or("Enter apply · Esc cancel"),
                INFO,
                false,
            ));
        }
    } else {
        if !app.online {
            lines.push(line("Offline · last known state", WARNING, false));
        } else if let Some(error) = state.read_error.as_ref().or(state.feedback.as_ref()) {
            if split_notice && error == super::PRIVATE_ONLY {
                let parts = if room < 32 {
                    ["Live Translate needs", "Private Copilot."]
                } else {
                    [
                        "Live Translate is private.",
                        "Use Copilot or a speech profile.",
                    ]
                };
                lines.extend(parts.map(|text| line(text, ERROR, false)));
            } else {
                lines.push(line(error, ERROR, false));
            }
        } else if state.reading()
            && state.past.is_none()
            && state.capture_status() == Some(super::CONSENT_PENDING)
        {
            lines.push(line(super::CONSENT_PENDING, WARNING, false));
        } else if state.reading() && !state.polling() {
            lines.push(line(
                if width < 48 {
                    "E Engineering · e Export"
                } else if width < 70 {
                    "E Engineering · e Export · r Rename · ? Ask"
                } else {
                    "E Engineering · e Export · r Rename · y Copy summary · ? Ask"
                },
                INFO,
                false,
            ));
        } else if state.reading() {
            lines.push(line(
                "r Rename · y Copy summary · e Export · ? Ask about this meeting",
                INFO,
                false,
            ));
        } else if state.screen == Screen::Ask {
            lines.push(line(
                "Read only · Add chat text on the capture page with consent",
                SUBDUED,
                false,
            ));
        } else {
            lines.push(line("", SUBDUED, false));
        }
        if split_notice {
            lines.resize_with(height - 1, || line("", SUBDUED, false));
        }
        if state.reading() && !ended_without_speech(state) {
            let help = if state.screen == Screen::Transcript {
                "/ Search · b Bookmark · B Bookmarks · c view · End latest · Esc back"
            } else {
                "←→ tabs · / Search · B Bookmarks · Esc back"
            };
            lines.push(line(help, SUBDUED, false));
        } else {
            lines.push(line(&help, SUBDUED, false));
        }
    }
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
