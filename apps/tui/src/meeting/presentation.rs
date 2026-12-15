use super::{Item, MODES, Op, Screen, State, label};
use crate::{
    chrome::{self, ERROR, INFO, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::{self, CompactOption, CompactPanel, PANEL, Panel, row, style},
    session::App,
    style::Color,
    terminal::{self, Editor, cell_width, safe, trim_cells},
    wire::field,
};

pub(super) fn items(state: &State) -> Vec<Item> {
    use Item::*;
    if state.screen == Screen::Setup {
        return vec![
            Link, Workspace, Agent, Provider, Model, Profile, Voice, Mode, Enable, Start, Join,
            Refresh,
        ];
    }
    if state.room["meeting_id"].is_null() {
        return vec![New, Refresh];
    }
    let mut rows = vec![
        if state.pending_agent.is_some() {
            RetryAgent
        } else {
            Chat
        },
        Transcript,
        Notes,
    ];
    if state.phase() == "ready" {
        if state.pending_agent.is_none() {
            rows.extend([Link, Mode, Enable, Join]);
        }
        rows.push(Leave);
    } else if state.active() {
        rows.extend([Mode, Enable, Mute, Interrupt, Speak, Leave]);
    } else {
        rows.push(New);
    }
    rows.push(Refresh);
    rows
}

fn entry(app: &App, item: Item, width: usize) -> CompactOption {
    let state = &app.meeting;
    let form = &state.setup;
    let room = &state.room;
    let setup = state.screen == Screen::Setup || state.phase() == "ready";
    let default = |key| {
        if form.provider.as_deref() == field(&state.caps, "default_provider") {
            field(&state.caps, key)
                .filter(|text| label(text))
                .unwrap_or("Host default")
        } else {
            "Host default"
        }
    };
    let input = |editor: &Editor, hint: &str| {
        if editor.text().is_empty() {
            hint.to_owned()
        } else {
            editor.text()
        }
    };
    let (title, value, ink) = match item {
        Item::Workspace => (
            "Workspace",
            app.location.workspace_id.as_ref().map_or_else(
                || app.location.directory.clone(),
                |id| format!("{} · {id}", app.location.directory),
            ),
            TEXT,
        ),
        Item::Agent => (
            "Agent",
            form.agent
                .clone()
                .unwrap_or_else(|| "Session default".into()),
            TEXT,
        ),
        Item::Provider => (
            "Live provider",
            form.provider
                .clone()
                .unwrap_or_else(|| "Host default".into()),
            TEXT,
        ),
        Item::Model => (
            "Live model",
            input(&form.model, default("default_model")),
            TEXT,
        ),
        Item::Profile => (
            "Stored profile",
            input(&form.profile, default("default_profile")),
            TEXT,
        ),
        Item::Voice => ("Voice", input(&form.voice, default("default_voice")), TEXT),
        Item::Link => ("Meet URL", input(&form.link, "Link or code"), INFO),
        Item::Mode => {
            let label = if setup {
                MODES[form.mode].1
            } else {
                MODES
                    .iter()
                    .find(|(m, _)| room["mode"] == *m)
                    .map_or("Unknown", |(_, label)| *label)
            };
            (
                if width < 38 { "Mode" } else { "Participation" },
                label.to_owned(),
                INFO,
            )
        }
        Item::Enable => {
            let enabled = if setup {
                form.enable
            } else {
                room["speaking_enabled"] == true
            };
            if enabled {
                ("Speak enabled", "On".into(), SUCCESS)
            } else {
                ("Speak enabled", "Off".into(), SUBDUED)
            }
        }
        Item::Chat => ("Private chat", "Open Session".into(), INFO),
        Item::RetryAgent => (
            "Retry agent",
            state.pending_agent.clone().unwrap_or_default(),
            WARNING,
        ),
        Item::Transcript => ("Transcript", "Read".into(), INFO),
        Item::Notes => ("Summary & actions", "Read".into(), INFO),
        Item::Start => ("Start private Session", "No audio".into(), INFO),
        Item::Join => ("Join Google Meet", "Visible".into(), WARNING),
        Item::Mute if room["muted"] == true => ("Unmute", "Muted".into(), WARNING),
        Item::Mute => ("Mute", "Unmuted".into(), TEXT),
        Item::Interrupt => (
            "Interrupt speech",
            if room["speaking"] == true {
                "Speaking".into()
            } else {
                String::new()
            },
            WARNING,
        ),
        Item::Speak => ("Speak…", "Review first".into(), WARNING),
        Item::Leave => ("Leave meeting", "Keep chat".into(), ERROR),
        Item::Refresh => ("Refresh", String::new(), SUBDUED),
        Item::New => ("New Meeting", String::new(), INFO),
    };
    let (value, ink) = if form.invalid_labels.contains(&item) {
        ("Invalid label".into(), ERROR)
    } else {
        (value, ink)
    };
    let value = trim_cells(&safe(&value), width.saturating_sub(11 + cell_width(title)));
    CompactOption {
        title: title.into(),
        description: None,
        value: (!value.is_empty()).then_some((value, ink)),
        detail: None,
    }
}

fn hint(app: &App, name: &str) -> String {
    app.keymap.label(name, false).unwrap_or_else(|| "—".into())
}

fn notice(app: &App) -> String {
    let state = &app.meeting;
    if !app.online {
        return "Offline · controls unavailable".into();
    }
    if let Some(op) = state.pending.filter(|op| op.writes()) {
        return match op {
            Op::Start => "Creating private Session…",
            Op::Agent => "Switching engineering agent…",
            Op::Join => "Requesting admission…",
            Op::Speak => "Submitting reviewed speech…",
            Op::Leave => "Leaving meeting…",
            _ => "Updating voice controls…",
        }
        .into();
    }
    if let Some(error) = &state.feedback {
        return error.clone();
    }
    if state.screen == Screen::Setup {
        return match &state.caps {
            caps if caps.is_null() => "Checking participant setup…".into(),
            caps if caps["enabled"] != true => {
                "Participant disabled · ycoding-runtime serve --meeting".into()
            }
            caps if caps["configured"] != true => field(caps, "setup_issue")
                .unwrap_or("Set up the host participant before joining")
                .into(),
            _ => "Visible self-hosted participant · chat stays private".into(),
        };
    }
    if !state.fresh {
        return "Checking meeting…".into();
    }
    if let Some(reason) = field(&state.room, "reason") {
        return reason.to_owned();
    }
    if state.room["meeting_id"].is_null() {
        return "No participant in this workspace".into();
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
    if state.reading() || matches!(state.screen, Screen::Speech | Screen::Review) {
        return document(app, size);
    }
    let setup = state.screen == Screen::Setup;
    let title = if setup {
        "New Meeting · Google Meet".into()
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
    let model = crate::target::model(app);
    let engineering = model.as_ref().and_then(|model| {
        Some(format!(
            "Private Session · {}/{}",
            field(model, "providerID")?,
            field(model, "id")?
        ))
    });
    let help = match controls[selected] {
        item if state.setup.invalid_labels.contains(&item) => "Invalid label · Backspace to clear",
        Item::Workspace => "Switch workspace, then open New Meeting there",
        Item::Provider | Item::Agent => "Select to cycle",
        Item::Mode => "Select to cycle · Listen and Private never speak",
        Item::Link => "Paste the link · visible self-hosted participant",
        Item::Profile => "Stored profile name only · never paste a key",
        Item::Model | Item::Voice => "Type to override the host default",
        Item::Enable => "Toggle speech · review public text separately",
        Item::Join => "Request admission as a visible participant",
        Item::Chat => "Private engineering Session · work continues after leaving",
        Item::RetryAgent => "Agent not confirmed · retry on the existing Session",
        Item::Notes => "Summary, decisions and proposed actions · read only",
        Item::Start => engineering
            .as_deref()
            .unwrap_or("Private Session · host model default"),
        _ => "Only reviewed speech goes to the room",
    };
    let arrows = format!(
        "{}{}",
        hint(app, "dialog.select.prev"),
        hint(app, "dialog.select.next")
    );
    let footer = [
        if width < 42 {
            format!("{arrows} · {submit} · esc")
        } else {
            format!("{arrows} move · {submit} select · esc back")
        },
        notice(app),
        help.into(),
    ];
    let mut output = dialog::compact_panel(&title, &options, selected, "", &footer, size);
    let form = &state.setup;
    let input = match controls[selected] {
        Item::Link => Some(&form.link),
        Item::Model => Some(&form.model),
        Item::Profile => Some(&form.profile),
        Item::Voice => Some(&form.voice),
        _ => None,
    };
    let panel = &mut output.panel;
    if let Some(editor) = input
        && let Some(&(y, _)) = output.options.iter().find(|(_, i)| *i == selected)
    {
        let x = 8 + cell_width(&options[selected].title);
        let room = width.saturating_sub(x + 4);
        if room > 0 {
            let (lines, (col, _)) = editor.view(room, 1);
            let line = &mut panel.lines[y];
            let text = if editor.text().is_empty() {
                options[selected].value.as_ref().map_or("", |(s, _)| s)
            } else {
                &lines[0]
            };
            let text = trim_cells(text, room);
            let field = format!("{text}{}", " ".repeat(room - cell_width(&text)));
            *line = crate::atelier::overlay(
                line,
                width,
                x,
                &field,
                style(
                    if editor.text().is_empty() {
                        SUBDUED
                    } else {
                        TEXT
                    },
                    chrome::BAND,
                    false,
                ),
            );
            panel.cursor = Some((panel.x + x + col.min(room - 1), panel.y + y));
        }
    }
    output
}

fn body(state: &State, width: usize) -> Vec<(String, Color, bool)> {
    let mut lines = Vec::new();
    let mut add = |text: &str, ink: Color, bold: bool| {
        for piece in terminal::wrap(text, width.saturating_sub(6)) {
            lines.push((piece, ink, bold));
        }
    };
    if state.screen == Screen::Review {
        add(&state.speech.text(), TEXT, false);
    } else if state.notes.is_null() {
        add("Loading meeting evidence…", SUBDUED, false);
    } else if state.screen == Screen::Transcript {
        for segment in state.notes["segments"].as_array().into_iter().flatten() {
            if let Some(text) = field(segment, "text") {
                add(text, TEXT, false);
            }
        }
        if let Some(text) = field(&state.room, "partial_transcript") {
            add(&format!("Live · {text}"), SUBDUED, false);
        }
    } else {
        for (heading, key) in [("SUMMARY", "summary"), ("PLAN", "plan")] {
            add(heading, INFO, true);
            add(
                field(&state.notes, key).unwrap_or("Not reported"),
                TEXT,
                false,
            );
        }
        for (heading, key) in [
            ("FINDINGS & DECISIONS", "findings"),
            ("PROPOSED ACTIONS", "proposals"),
        ] {
            add(heading, INFO, true);
            let items = state.notes[key].as_array().map_or(&[][..], Vec::as_slice);
            if items.is_empty() {
                add("Not reported", SUBDUED, false);
            }
            for item in items {
                if let Some(text) = field(item, "text") {
                    add(
                        &format!("{} · {text}", field(item, "status").unwrap_or("Unknown")),
                        TEXT,
                        false,
                    );
                }
            }
        }
    }
    if lines.is_empty() {
        lines.push(("No transcript yet".into(), SUBDUED, false));
    }
    lines
}

pub(super) fn range(state: &State, size: (usize, usize)) -> (usize, usize) {
    let (_, _, width, height) = dialog::compact_geometry(size);
    let page = height
        .saturating_sub(if state.screen == Screen::Review { 6 } else { 4 })
        .max(1);
    (page, body(state, width).len().saturating_sub(page))
}

fn document(app: &App, size: (usize, usize)) -> CompactPanel {
    let state = &app.meeting;
    let (_, _, width, height) = dialog::compact_geometry(size);
    let review = state.screen == Screen::Review;
    let page = height.saturating_sub(if review { 6 } else { 4 }).max(1);
    let title = match state.screen {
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
        let body = body(state, width);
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
        if review {
            format!(
                "{arrows} choose · {submit} confirm · {}/{} read",
                hint(app, "dialog.select.page_up"),
                hint(app, "dialog.select.page_down")
            )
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
    if let Some(error) = &state.feedback {
        lines.push(line(error, ERROR, false));
    } else if review && (width < 26 || height < 8) {
        lines.push(line("Enlarge to speak", WARNING, false));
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
