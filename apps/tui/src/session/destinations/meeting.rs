use super::{
    Action, App, Command, Content, Detail, Do, Field, Key, Modal, Next, Review, Row, Value, field,
    fingerprint, json, preferences::flag, switcher,
};
use crate::{
    controls, interaction, keymap,
    meeting::{self, Control, Target},
    terminal,
    voice::VoiceAction,
};
use std::sync::Arc;
use ycoding_client::Scope;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Source(&'static str),
    Mic,
    Audience,
    Join,
    Start,
    Refresh,
    Recording(String),
    ReadHistory,
    Engineering(meeting::Entry),
    Open(&'static str),
    Change(Control, Target),
    Transcript,
    Ask(Target),
    Chat(Target),
    Citation(String),
    LocalSearch,
    Export(bool),
    Draft(String),
    Voice(char, u64),
    Grant(String, char),
}

#[derive(Clone)]
struct Record {
    id: String,
    title: String,
    data: Option<Arc<Value>>,
}

pub(super) struct State {
    target: Option<Target>,
    source: &'static str,
    mic: bool,
    audience: meeting::Audience,
    include: bool,
    history: Option<Vec<Value>>,
    record: Option<Record>,
    reading: Option<u64>,
    error: Option<String>,
    searching: bool,
    exported: bool,
    sent: bool,
}

impl State {
    pub(super) fn new(app: &App) -> Self {
        let (source, mic) = controls::capture_defaults(app);
        Self {
            target: app.meeting.target(),
            source,
            mic,
            audience: meeting::Audience::default(),
            include: false,
            history: None,
            record: None,
            reading: None,
            error: None,
            searching: false,
            exported: false,
            sent: false,
        }
    }

    fn target(&self, app: &App) -> Option<Target> {
        let current = app.meeting.target()?;
        if self.record.is_some()
            || self.target.as_ref().is_some_and(|target| {
                target.room != current.room || target.session != current.session
            })
        {
            return None;
        }
        Some(current)
    }

    fn data<'a>(&'a self, app: &'a App) -> Option<&'a Value> {
        if let Some(record) = &self.record {
            return record
                .data
                .as_deref()
                .filter(|v| v["meeting_id"] == record.id);
        }
        let target = self.target(app)?;
        (app.meeting.notes["meeting_id"] == target.room).then_some(&app.meeting.notes)
    }

    fn history(&mut self, app: &App) -> Action {
        if !app.online {
            self.error = Some("Offline · reconnect to read meeting history.".into());
            return Action::None;
        }
        let (topic, operation, input) = if let Some(record) = &self.record {
            (
                controls::Topic::Recap,
                "meeting.intelligence",
                json!({"query":{},"meeting_id":record.id,"include_transcript_channels":true}),
            )
        } else {
            (
                controls::Topic::Recaps,
                "meeting.list",
                json!({"query":{},"limit":50}),
            )
        };
        let (serial, request) = controls::job(
            topic,
            operation,
            Scope::Location(app.location.clone()),
            input,
        );
        self.error = None;
        self.reading = Some(serial);
        Action::Service(vec![request])
    }

    fn rows(&self, app: &App) -> Vec<Row> {
        let mut rows = Vec::new();
        if app.online
            && let Some(history) = &self.history
        {
            for entry in history {
                if let Some(id) = field(entry, "meeting_id") {
                    rows.push(
                        row(
                            field(entry, "title").unwrap_or("Meeting"),
                            field(entry, "status").unwrap_or("Unknown"),
                            Intent::Recording(id.to_owned()),
                        )
                        .describe(format!(
                            "{id} · {}",
                            field(entry, "updated_at").unwrap_or("Time not reported")
                        )),
                    );
                }
            }
        }
        if self.reading.is_none() {
            rows.push(row("Refresh history", "Read", Intent::ReadHistory));
        }
        rows
    }
}

fn row(label: impl Into<String>, value: impl Into<String>, intent: Intent) -> Row {
    Row::new(label, value, Do::Meeting(intent))
}
fn open(label: &str, value: impl Into<String>, id: &'static str) -> Row {
    row(label, value, Intent::Open(id))
}
fn control(label: &str, value: &str, action: Control, target: &Target) -> Row {
    row(label, value, Intent::Change(action, target.clone()))
}
fn mic(state: &State) -> Row {
    row("Microphone", flag(state.mic), Intent::Mic)
        .describe("Applies to this request only. Audio starts after source sharing.")
}
fn source(state: &State) -> &'static str {
    if state.source == "system-audio" {
        "System audio"
    } else {
        "Meeting tab"
    }
}
fn source_status(app: &App) -> String {
    if !app.online {
        return "Offline · reconnect before sharing audio.".into();
    }
    if let Some(reason) = &app.meeting.read_error {
        return format!("Could not check the room: {reason}");
    }
    if app.meeting.writing() {
        return "Waiting for the runtime to confirm…".into();
    }
    if let Some(feedback) = &app.meeting.feedback {
        return feedback.clone();
    }
    if !app.capabilities.meeting_ready() {
        return app.capabilities.meeting_issue();
    }
    if !app.meeting.confirmed() {
        return "Checking the current room…".into();
    }
    if app.meeting.active() {
        return "Already in a meeting. Review the current source first.".into();
    }
    "Capture starts only after source sharing.".into()
}

fn capture(detail: &Detail, app: &App) -> Content {
    let state = &detail.meeting;
    let mut rows = if detail.id == "source" {
        vec![
            row(
                "Meeting tab",
                if state.source == "meet-tab" {
                    "Selected"
                } else {
                    "Choose"
                },
                Intent::Source("meet-tab"),
            ),
            row(
                "System audio",
                if state.source == "system-audio" {
                    "Selected"
                } else {
                    "Local"
                },
                Intent::Source("system-audio"),
            ),
            mic(state),
            open("Paste meeting link", "Open", "link"),
        ]
    } else {
        let link = detail.text.text();
        vec![
            Row::new(
                "Meeting link",
                if link.is_empty() { "Paste URL" } else { &link },
                Do::Edit(Field::Text),
            )
            .describe("Use a Google Meet code or canonical HTTPS link."),
            row("Audience", state.audience.label(), Intent::Audience)
                .describe("Participant when addressed or Private Copilot. Speech starts off."),
            mic(state),
            open("Source", source(state), "source"),
        ]
    };
    let note = source_status(app);
    if app.meeting.active() {
        rows.push(open("Live room", "Review", "live"));
    } else if !app.capabilities.meeting_ready() {
        rows.push(Row::link("Meeting defaults", "Setup", "setmeet").describe(&note));
    } else if app.online && app.meeting.confirmed() && !state.sent {
        let label = if detail.id == "source" {
            "Start recording"
        } else {
            "Join preview"
        };
        rows.push(
            row(
                label,
                "Confirm",
                if detail.id == "source" {
                    Intent::Start
                } else {
                    Intent::Join
                },
            )
            .describe(format!(
                "{} · Mic {} · {}",
                source(state),
                flag(state.mic),
                note
            ))
            .key(format!(
                "{}:{}:{}:{:?}:{:?}",
                label,
                state.source,
                state.mic,
                state.audience,
                app.meeting.target()
            )),
        );
    }
    if !app.meeting.confirmed() && !app.meeting.writing() {
        rows.push(row("Check room", "Refresh", Intent::Refresh));
    }
    Content::new(note, rows)
}

fn time(value: Option<u64>) -> String {
    value.map_or_else(
        || "Time not reported".into(),
        |time| format!("{}:{:02}", time / 60000, time / 1000 % 60),
    )
}
fn citation(item: &Value) -> Option<Row> {
    let id = field(item, "id")?;
    let text = field(item, "text")?;
    let mut parts = vec![format!(
        "{id} · {}",
        field(item, "source").unwrap_or("Source not reported")
    )];
    for name in ["text", "original_text", "translated_text"] {
        if let Some(value) = field(item, name)
            && !parts.iter().any(|part| part == value)
        {
            parts.push(value.to_owned());
        }
    }
    Some(
        Row::fact(
            terminal::trim_cells(text, 120),
            time(item["start_ms"].as_u64()),
        )
        .describe(parts.join("\n"))
        .key(format!("segment:{id}")),
    )
}

fn evidence(detail: &Detail, app: &App) -> Content {
    let state = &detail.meeting;
    let mut rows = Vec::new();
    let live = state.target(app);
    let title = state
        .record
        .as_ref()
        .map(|r| r.title.as_str())
        .or_else(|| {
            live.as_ref()
                .and_then(|_| field(&app.meeting.room, "title"))
        })
        .unwrap_or("Meeting");
    let current = live.is_some();
    let data = state.data(app);
    if matches!(
        detail.id,
        "recap" | "meetingactions" | "notes" | "transcript"
    ) && let Some(id) = detail.reviewed_id(app)
    {
        rows.push(row(
            "Engineering review",
            "E · Private",
            Intent::Engineering(meeting::Entry::Recap(id)),
        ));
    }
    let list = |name: &str| {
        data.and_then(|payload| payload.get(name))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let segments = list("segments");
    let redacted = state.record.is_some() && !app.online;
    if redacted {
        return Content::new(
            "Offline · reconnect to inspect meeting history.",
            [Row::go("recaps")],
        );
    }
    if let Some(error) = state.error.as_deref().or(app
        .meeting
        .read_error
        .as_deref()
        .filter(|_| current))
    {
        rows.push(Row::fact("Evidence unavailable", "Inspect").describe(error));
    }
    if detail.id == "ask" {
        let input = detail.text.text();
        rows.push(Row::new(
            "Question",
            if input.is_empty() {
                "Type here"
            } else {
                &input
            },
            Do::Edit(Field::Text),
        ));
        if let Some(target) = &live {
            rows.push(
                row(
                    "Include transcript",
                    flag(state.include),
                    Intent::Transcript,
                )
                .describe("Attach recent finalized speech to the private question."),
            );
            if let Some(status) = app.meeting.question(target, input.trim()) {
                rows.push(Row::fact(status, "Private"));
            } else if app.id.as_ref() != Some(&target.session) {
                rows.push(
                    row(
                        "Open private Session",
                        "Review",
                        Intent::Chat(target.clone()),
                    )
                    .describe(&target.session),
                );
            } else if app.meeting.active()
                && app.meeting.confirmed()
                && app.online
                && !app.meeting.is_disconnected()
                && app.meeting.phase() != "leaving"
                && detail.origin.verified(app).is_ok()
            {
                rows.push(
                    row("Ask privately", "Send", Intent::Ask(target.clone())).describe(format!(
                        "{} · {} · Not spoken to participants",
                        target.room, target.session
                    )),
                );
            } else {
                rows.push(Row::fact("No confirmed active meeting", "Not sent"));
            }
        } else {
            rows.push(Row::fact("No active meeting selected", "Private only"));
        }
        if !segments.is_empty() {
            rows.push(row("Search transcript", "Local", Intent::LocalSearch));
            if state.searching && !input.trim().is_empty() {
                let query = input.trim().to_lowercase();
                let mut matches = segments
                    .iter()
                    .filter(|s| {
                        field(s, "text").is_some_and(|text| text.to_lowercase().contains(&query))
                    })
                    .filter_map(citation)
                    .peekable();
                if matches.peek().is_none() {
                    rows.push(Row::fact("No matching speech", "Local search"));
                }
                rows.extend(matches);
            }
        }
        rows.push(Row::go("meet"));
        return Content::new(format!("Private meeting question · {title}"), rows);
    }
    if state.record.is_none() && !current {
        let reason = if !app.online {
            "Offline · reconnect to read meeting evidence."
        } else if state.target.is_some() {
            "The meeting changed. Open the current room again."
        } else {
            "No meeting selected. Choose an active room or a recording."
        };
        return Content::new(
            reason,
            [
                Row::go("meet"),
                Row::go("recaps"),
                row("Refresh room", "Read", Intent::Refresh),
            ],
        );
    }
    if detail.id == "activity" && current {
        let room = &app.meeting.room;
        rows.push(
            Row::fact("Meeting", app.meeting.phase())
                .describe(field(room, "reason").unwrap_or(title)),
        );
        rows.push(
            Row::fact("Source", field(room, "source").unwrap_or("Unknown source")).describe(
                app.meeting
                    .capture_status()
                    .unwrap_or("Audio level not reported"),
            ),
        );
        rows.push(Row::fact(
            "Microphone",
            room["include_mic"].as_bool().map_or("State unknown", flag),
        ));
        if let Some(ms) = room["latency_ms"].as_u64() {
            rows.push(Row::fact("Latency", format!("{ms} ms")));
        }
        if let Some(ms) = room["dropped_audio_ms"].as_u64() {
            rows.push(Row::fact("Dropped audio", format!("{ms} ms")));
        }
        if let Some(target) = &live {
            rows.push(
                row("Private Session", "Open", Intent::Chat(target.clone()))
                    .describe(&target.session),
            );
        }
        for segment in segments.iter().rev() {
            if let Some(id) = field(segment, "id") {
                rows.push(
                    row(
                        field(segment, "source").unwrap_or("Finalized segment"),
                        time(segment["start_ms"].as_u64()),
                        Intent::Citation(id.into()),
                    )
                    .describe(id),
                );
            }
        }
    }
    if detail.id == "transcript" {
        if current
            && app.online
            && let Some(partial) = app.meeting.live_partial()
        {
            rows.push(Row::fact(partial, "Live").key(format!(
                "segment:{}",
                field(&app.meeting.room, "partial_segment_id").unwrap_or("pending")
            )));
        }
        if controls::follow_transcript(app) && current {
            rows.extend(segments.iter().rev().filter_map(citation));
        } else {
            rows.extend(segments.iter().filter_map(citation));
        }
        if rows.is_empty() {
            rows.push(Row::fact(
                if data.is_some() {
                    "No finalized speech"
                } else {
                    "Transcript not loaded"
                },
                "Meeting",
            ));
        }
        rows.push(open("Create note", "Draft", "notes"));
        rows.push(open("Search transcript", "Local", "ask"));
    } else if let Some(payload) = data
        && detail.id != "activity"
    {
        for (name, label) in [("summary", "Summary"), ("plan", "Follow-ups")] {
            if let Some(value) = field(payload, name) {
                rows.push(Row::fact(label, "Read").describe(value));
            }
        }
        for (key, kind) in [("findings", "Finding"), ("proposals", "Suggested action")] {
            if detail.id == "meetingactions" && key != "proposals" {
                continue;
            }
            for entry in list(key) {
                let (Some(id), Some(text)) = (field(entry, "id"), field(entry, "text")) else {
                    continue;
                };
                let status = field(entry, "status").unwrap_or("Status unknown");
                rows.push(
                    Row::fact(terminal::trim_cells(text, 100), status)
                        .describe(format!("{kind} · {id}\n{text}"))
                        .key(format!("{key}:{id}:{}", fingerprint(text.as_bytes()))),
                );
                for source in entry["segment_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    rows.push(
                        row(
                            "Jump to cited moment",
                            source,
                            Intent::Citation(source.to_owned()),
                        )
                        .key(format!("{key}:{id}:{source}")),
                    );
                }
                if detail.id == "meetingactions" {
                    rows.push(
                        row("Add to draft", "Review", Intent::Draft(id.to_owned()))
                            .key(format!("draft:{id}:{}", fingerprint(text.as_bytes()))),
                    );
                }
            }
        }
        if rows.is_empty() {
            rows.push(Row::fact("No recorded notes or suggestions", "Meeting"));
        }
        if detail.id != "meetingactions" {
            rows.push(open("Suggested actions", "Review", "meetingactions"));
        }
        if detail.id == "notes" {
            rows.push(Row::new("Add note","Draft",Do::Edit(Field::Text)).describe("Write a private note and put it in your draft. This does not edit the recording."));
            if !detail.text.text().trim().is_empty() {
                rows.push(row(
                    "Add note to draft",
                    "Review",
                    Intent::Draft(String::new()),
                ));
            }
        }
        rows.push(open("Transcript", segments.len().to_string(), "transcript"));
    }
    if data.is_some() {
        let transcript = detail.id == "transcript";
        if !state.exported {
            rows.push(row(
                if transcript {
                    "Export transcript"
                } else {
                    "Export notes"
                },
                "Save locally",
                Intent::Export(transcript),
            ));
        } else {
            rows.push(Row::fact(
                "Export",
                app.meeting.feedback.as_deref().unwrap_or("Saving…"),
            ));
        }
    }
    if current {
        rows.push(open("Back to room", "Live", "live"));
    } else if detail.id != "recap" {
        rows.push(open("Return to recap", "Back", "recap"));
    }
    rows.push(Row::go("recaps"));
    if state.reading.is_none() {
        rows.push(row(
            "Refresh evidence",
            "Read",
            if state.record.is_some() {
                Intent::ReadHistory
            } else {
                Intent::Refresh
            },
        ));
    }
    Content::new(
        if state.reading.is_some() {
            "Loading recording…"
        } else {
            title
        },
        rows,
    )
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    let state = &detail.meeting;
    let caps = &app.capabilities;
    let room = &app.meeting;
    match detail.id {
        "meet" | "meetmenu" => {
            let label = if app.online && room.confirmed() {
                room.phase()
            } else {
                "Not confirmed"
            };
            let rows = if detail.id == "meetmenu" {
                vec![
                    Row::link("Meetings", "Open", "meet"),
                    open("Live room", label, "live"),
                    open("Source", source(state), "source"),
                    Row::link("Recaps", "View", "recaps"),
                    Row::link("Preferences", "Open", "setmeet"),
                ]
            } else {
                let mut rows = vec![
                    open("Start meeting", "Choose source", "source"),
                    open("Join with link", "Paste", "link"),
                    row(
                        "Engineering review",
                        "e · Private",
                        Intent::Engineering(meeting::Entry::History),
                    ),
                    row(
                        "Import recording",
                        "i · File or package",
                        Intent::Engineering(meeting::Entry::Import),
                    ),
                    row(
                        "Passive recording",
                        "p · Local device",
                        Intent::Engineering(meeting::Entry::Passive),
                    ),
                    Row::link("Recent meetings", "View", "recaps"),
                    Row::link("Audio settings", "Edit", "setvoice"),
                ];
                if room.id().is_some() {
                    rows.insert(0, open("Live room", label, "live"));
                }
                rows.push(Row::link("Meeting controls", "Open", "meetmenu"));
                rows
            };
            Content::new(
                format!(
                    "{} · Mic {} · {}",
                    source(state),
                    flag(state.mic),
                    source_status(app)
                ),
                rows,
            )
        }
        "source" | "link" => capture(detail, app),
        "recaps" => {
            let note = if !app.online {
                "Offline · reconnect to view meeting history"
            } else if let Some(error) = &state.error {
                error
            } else if state.reading.is_some() {
                "Loading recordings…"
            } else if state.history.as_ref().is_none_or(Vec::is_empty) {
                "No meetings recorded here yet."
            } else {
                "Recent recordings and notes"
            };
            Content::new(note, state.rows(app))
        }
        "recap" | "meetingactions" | "transcript" | "notes" | "ask" | "activity" => {
            evidence(detail, app)
        }
        "live" | "speech" | "end" => {
            let Some(target) = state.target(app) else {
                return Content::new(
                    if !app.online {
                        "Offline · reconnect to check the meeting."
                    } else if state.target.is_some() {
                        "The active meeting changed. Select it again."
                    } else {
                        "No active meeting confirmed."
                    },
                    [
                        Row::go("meet"),
                        open("Select a source", "Choose", "source"),
                        row("Check room", "Read", Intent::Refresh),
                    ],
                );
            };
            let confirmed =
                app.online && room.confirmed() && !switcher::suppressed(app, &target.session);
            let active = confirmed
                && (room.active() || room.phase() == "ready")
                && room.phase() != "leaving";
            let label = field(&room.room, "title").unwrap_or(&target.room);
            let note = if !app.online {
                "Offline · recording state unknown"
            } else if room.writing() {
                "Updating meeting…"
            } else if let Some(reason) = room.read_error.as_deref().or(room.feedback.as_deref()) {
                reason
            } else if !confirmed {
                "Current room not confirmed"
            } else if room.paused() {
                "Paused"
            } else {
                room.capture_status().unwrap_or(room.phase())
            };
            if detail.id == "end" {
                if active && !state.sent {
                    return Content::gate(
                        detail.title(),
                        format!(
                            "Stop sharing audio for {label} ({}) and keep the notes?",
                            target.room
                        ),
                        [
                            Row::new("Keep recording", "Esc", Do::Back),
                            control("End and review", "Confirm", Control::Leave, &target),
                        ],
                    );
                }
                return Content::new(
                    format!("{note} · No confirmed meeting to end"),
                    [open("Meeting recap", "Read", "recap"), Row::go("meet")],
                );
            }
            let mut rows = Vec::new();
            if detail.id == "live" {
                rows.extend([
                    open(
                        "Transcript",
                        if active && room.live_partial().is_some() {
                            "Live"
                        } else {
                            "Read"
                        },
                        "transcript",
                    ),
                    open("Notes", "Read", "notes"),
                    open("Activity", "Inspect", "activity"),
                    open("Ask", "Private", "ask"),
                ]);
                if active {
                    let action = if room.retry_capture() {
                        "Retry capture"
                    } else if room.paused() {
                        "Resume"
                    } else {
                        "Pause"
                    };
                    rows.push(control(action, "Space", Control::Pause, &target));
                    rows.push(open("End meeting", "Review", "end"));
                }
                rows.push(open("Speech", "Controls", "speech"));
                if room.phase() == "left" {
                    rows.push(open("Meeting recap", "Open", "recap"));
                }
            } else {
                if active && room.room["capture_state"].is_null() && room.room["mode"] != "listen" {
                    if room.live_translate_active() {
                        rows.push(Row::fact("Live translation", "Private · no public speech"));
                    } else {
                        rows.push(control(
                            "Speak response",
                            flag(room.room["speaking_enabled"] == true),
                            Control::Enable,
                            &target,
                        ));
                    }
                    if room.can_speak() {
                        rows.push(control(
                            "Prepare response",
                            "Review",
                            Control::Speak,
                            &target,
                        ));
                    }
                    rows.push(control(
                        if room.room["muted"] == true {
                            "Unmute"
                        } else {
                            "Mute"
                        },
                        "Playback",
                        Control::Mute,
                        &target,
                    ));
                    if room.room["speaking"] == true {
                        rows.push(control(
                            "Interrupt speech",
                            "Stop",
                            Control::Interrupt,
                            &target,
                        ));
                    }
                } else {
                    rows.push(
                        Row::fact("Public speech unavailable", "Listen only").describe(
                            "Speaking needs an active, unmuted meeting with speech enabled.",
                        ),
                    );
                }
                rows.push(Row::link(
                    "Voice",
                    field(&room.room, "voice").unwrap_or("Default"),
                    "setvoice",
                ));
                rows.push(open("Back to room", "Live", "live"));
            }
            rows.push(row("Check room", "Refresh", Intent::Refresh));
            Content::new(format!("{label} · {note}"), rows)
        }
        "voicemenu" => Content::new(
            if caps.voice_ready() {
                app.voice.route_summary(caps)
            } else {
                caps.voice_issue()
            },
            [
                Row::link("Start voice", "Open", "voice"),
                Row::link("Choose voice", "Preview", "setvoice"),
                Row::link("Speech output", "Controls", "speech"),
            ],
        ),
        "voice" => {
            let (status, error, generation) = app.voice.current_status();
            let mut rows = Vec::new();
            if app.voice.is_active() {
                if matches!(status, "Muted" | "Listening" | "Speaking") {
                    rows.push(row(
                        "Microphone",
                        if status == "Muted" { "Unmute" } else { "Mute" },
                        Intent::Voice(keymap::VOICE_MUTE, generation),
                    ));
                    rows.push(row(
                        "Interrupt playback",
                        "Stop",
                        Intent::Voice(keymap::VOICE_INTERRUPT_PLAYBACK, generation),
                    ));
                }
                if status != "Stopping" {
                    rows.push(row(
                        "End voice",
                        "Stop",
                        Intent::Voice(keymap::VOICE_STOP, generation),
                    ));
                }
            } else if app.id.is_none() {
                rows.push(Row::new(
                    "Choose a Session",
                    "Before starting voice",
                    Do::Choose,
                ));
            } else if caps.voice_ready() {
                rows.push(
                    row(
                        "Microphone",
                        "Start",
                        Intent::Voice(keymap::VOICE_START, generation),
                    )
                    .describe("Request access and start the voice conversation in this Session."),
                );
            } else {
                rows.push(
                    Row::link("Voice setup", "Configure", "setvoice").describe(caps.voice_issue()),
                );
            }
            rows.push(Row::link(
                "Output",
                app.voice.output.as_deref().unwrap_or("System default"),
                "setvoice",
            ));
            rows.push(
                Row::command(
                    "Voice route and preview",
                    app.voice.selected_voice(),
                    Command::Voice,
                )
                .describe("Change provider, voice, language, speed and cues or request a preview."),
            );
            rows.push(Row::link(
                "Return to chat",
                "Keep",
                if app.id.is_some() { "focus" } else { "home" },
            ));
            Content::new(
                error.map_or_else(
                    || {
                        if !caps.voice_ready() {
                            caps.voice_issue()
                        } else {
                            format!(
                                "{} · {} · {status}",
                                app.voice.selected_voice(),
                                app.voice.preferences().locale.label()
                            )
                        }
                    },
                    str::to_owned,
                ),
                rows,
            )
        }
        "control" => {
            let mut rows = vec![Row::link("Surface", "Isolated browser", "browser")];
            if let Some((generation, label)) = interaction::verified_grant(app) {
                rows.push(Row::fact("Current grant", &label));
                if interaction::can_resume(app) {
                    rows.push(row(
                        "Resume control",
                        "Resume",
                        Intent::Grant(generation.into(), keymap::INTERACTION_RESUME),
                    ));
                } else if interaction::can_control(app, "pause") {
                    rows.push(row(
                        "Pause control",
                        "Pause",
                        Intent::Grant(generation.into(), keymap::INTERACTION_PAUSE),
                    ));
                }
                rows.push(
                    Row::new(
                        "Stop control",
                        "Review",
                        Do::Review(Review::Control(generation.into())),
                    )
                    .describe(label),
                );
            }
            rows.push(
                Row::command("Open live control", "Show", Command::Interaction)
                    .describe("Reveal controls for this Session. The native grant is separate."),
            );
            rows.push(Row::link("Permissions", "Edit", "setprivacy"));
            Content::new(
                interaction::footer(app)
                    .map_or_else(|| "No live control confirmed".into(), |status| status.0),
                rows,
            )
        }
        "browser" => Content::new(
            "Reconnect to check the isolated browser.",
            [
                Row::command("Check browser", "Read", Command::IsolatedBrowser),
                Row::link("Connect Chrome", "Choose", "chrome"),
            ],
        ),
        "chrome" => Content::new(
            "Extension setup",
            [
                Row::command("Connect Chrome", "Instructions", Command::Chrome),
                Row::go("browser"),
            ],
        ),
        _ => unreachable!(),
    }
}

impl Detail {
    fn reviewed_id(&self, app: &App) -> Option<String> {
        if !app.online
            || self.meeting.reading.is_some()
            || self.meeting.record.is_none() && app.meeting.active()
        {
            return None;
        }
        field(self.meeting.data(app)?, "meeting_id").map(str::to_owned)
    }

    pub(crate) fn live_meeting(&self, app: &App) -> Option<&'static str> {
        (matches!(
            self.id,
            "meet"
                | "source"
                | "link"
                | "live"
                | "activity"
                | "speech"
                | "transcript"
                | "notes"
                | "ask"
                | "end"
                | "meetingactions"
                | "recap"
        ) && self.meeting.record.is_none()
            && self.origin.current(app))
        .then_some(self.id)
    }

    pub(super) fn read_history(&mut self, app: &App) -> Action {
        self.meeting.history(app)
    }

    pub(super) fn meeting_key(&mut self, app: &mut App, key: &Key) -> Option<Next> {
        if self.edit.is_some() {
            return None;
        }
        if self.prefixed.is_none() && app.keymap.select_in_scope(false, key).is_none() {
            let entry = match (self.id, key) {
                ("meet", Key::Char(keymap::meeting::ENGINEERING)) => Some(meeting::Entry::History),
                ("meet", Key::Char(keymap::meeting::IMPORT)) => Some(meeting::Entry::Import),
                ("meet", Key::Char(keymap::meeting::PASSIVE)) => Some(meeting::Entry::Passive),
                (
                    "recap" | "meetingactions" | "notes" | "transcript",
                    Key::Char(keymap::meeting::RECAP),
                ) => self.reviewed_id(app).map(meeting::Entry::Recap),
                _ => None,
            };
            if let Some(entry) = entry {
                return Some(self.meeting_action(app, Intent::Engineering(entry)));
            }
        }
        if self.id == "live"
            && key == &Key::Char(' ')
            && let Some(target) = self.meeting.target(app)
        {
            return Some(self.meeting_action(app, Intent::Change(Control::Pause, target)));
        }
        if self.id == "voice"
            && let Key::Char(c) = key
            && matches!(
                *c,
                keymap::VOICE_MUTE
                    | keymap::VOICE_STOP
                    | keymap::VOICE_INTERRUPT_PLAYBACK
                    | keymap::VOICE_START
            )
        {
            return Some(self.meeting_action(app, Intent::Voice(*c, app.voice.current_status().2)));
        }
        None
    }

    pub(super) fn meeting_action(&mut self, app: &mut App, action: Intent) -> Next {
        if !self.origin.current(app) {
            return Next::Stay;
        }
        match action {
            Intent::Source(choice) => {
                self.meeting.source = choice;
                self.meeting.sent = false;
            }
            Intent::Mic => {
                self.meeting.mic = !self.meeting.mic;
                self.meeting.sent = false;
            }
            Intent::Audience => {
                self.meeting.audience.toggle();
                self.meeting.sent = false;
            }
            Intent::Transcript => self.meeting.include = !self.meeting.include,
            Intent::LocalSearch => self.meeting.searching = true,
            Intent::ReadHistory => return Next::dispatch(self.read_history(app)),
            Intent::Refresh => {
                if !app.online {
                    self.fail("Reconnect to check this meeting.");
                    return Next::Stay;
                }
                if self.meeting.target.as_ref().is_some_and(|t| {
                    app.meeting
                        .target()
                        .is_some_and(|live| live.room != t.room || live.session != t.session)
                }) {
                    self.fail("The meeting changed. Choose a room from Meetings.");
                    return Next::Stay;
                }
                meeting::inspect(app, self.id);
            }
            Intent::Start | Intent::Join => {
                if self.meeting.sent || self.meeting.record.is_some() || app.meeting.writing() {
                    return Next::Stay;
                }
                if self.meeting.target.is_some() && self.meeting.target(app).is_none() {
                    self.fail("The room changed. Review Meetings again.");
                    return Next::Stay;
                }
                let link = matches!(action, Intent::Join).then(|| self.text.text());
                if link.is_some() {
                    app.meeting.audience = self.meeting.audience;
                }
                match meeting::capture(app, self.meeting.source, self.meeting.mic, link.as_deref())
                {
                    Ok(()) => {
                        self.meeting.sent = true;
                        return Next::Open("live");
                    }
                    Err(reason) => self.fail(reason),
                }
            }
            Intent::Change(operation, target) => {
                if self.meeting.target(app).as_ref() != Some(&target)
                    || switcher::suppressed(app, &target.session)
                    || self.meeting.sent
                    || app.backend_epoch().is_empty()
                {
                    self.fail("The room changed. Review it again.");
                    return Next::Stay;
                }
                if !meeting::change(app, &target, operation) {
                    self.fail("Control unavailable for the current room. Check its status.");
                    return Next::Stay;
                }
                if operation == Control::Speak {
                    return Next::Use(Do::Meeting(Intent::Change(operation, target)));
                }
                if operation == Control::Leave {
                    self.meeting.sent = true;
                    return Next::Open("recap");
                }
                self.reset();
            }
            Intent::Ask(target) => {
                if self.meeting.target(app).as_ref() != Some(&target)
                    || self.origin.verified(app).is_err()
                    || !app.can_write()
                {
                    self.fail("Check the active meeting and private Session again.");
                    return Next::Stay;
                }
                if let Err(reason) =
                    meeting::ask(app, &target, &self.text.text(), self.meeting.include)
                {
                    self.fail(reason);
                } else {
                    self.reset();
                }
            }
            Intent::Grant(generation, key) => {
                if self.origin.verified(app).is_err()
                    || interaction::verified_grant(app)
                        .is_none_or(|(current, _)| current != generation)
                {
                    self.fail("The live control grant changed. Nothing was sent.");
                    return Next::Stay;
                }
                interaction::key(app, &Key::Char(key));
            }
            Intent::Voice(key, generation) => {
                if app.voice.current_status().2 != generation {
                    return Next::Stay;
                }
                if key == keymap::VOICE_START {
                    if app.id.is_none() {
                        return Next::Choose;
                    }
                    if let Err(reason) = self.origin.verified(app) {
                        self.fail(reason);
                        return Next::Stay;
                    }
                }
                match app
                    .voice
                    .key_action(Key::Char(key), app.online, &app.capabilities)
                {
                    VoiceAction::Start => return Next::dispatch(Action::StartVoice),
                    VoiceAction::StartAudition => {
                        return Next::dispatch(Action::StartVoiceAudition);
                    }
                    VoiceAction::PreferencesChanged => {
                        app.voice.save_preferences(&app.location.directory)
                    }
                    VoiceAction::None => {}
                }
            }
            Intent::Draft(id) => {
                let input = if id.is_empty() {
                    Some(self.text.text())
                } else {
                    self.meeting
                        .data(app)
                        .and_then(|data| data["proposals"].as_array())
                        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
                        .and_then(|row| field(row, "text"))
                        .map(str::to_owned)
                };
                let Some(text) = input.filter(|text| !text.trim().is_empty()) else {
                    self.fail("This action is no longer available.");
                    return Next::Stay;
                };
                let mut draft = app.draft.clone();
                draft.clear_selection();
                let before = draft.text();
                draft.insert(&text);
                if draft.text().len() != before.len() + text.len() {
                    self.fail("The complete note does not fit. The original draft is unchanged.");
                    return Next::Stay;
                }
                app.draft = draft;
                return Next::Open("editor");
            }
            Intent::Export(transcript) => {
                if !app.online || self.meeting.exported {
                    return Next::Stay;
                }
                let Some(data) = self.meeting.data(app) else {
                    self.fail("Review the current recording first.");
                    return Next::Stay;
                };
                let Some(id) = field(data, "meeting_id").map(str::to_owned) else {
                    return Next::Stay;
                };
                let title = self
                    .meeting
                    .record
                    .as_ref()
                    .map(|r| r.title.as_str())
                    .or_else(|| field(&app.meeting.room, "title"))
                    .unwrap_or("Meeting");
                let text = meeting::State::export_record(title, data, transcript);
                if text.trim() == title.trim() {
                    self.fail("No retained text to export.");
                    return Next::Stay;
                }
                if !app.meeting.start_export(&id) {
                    self.fail("A meeting export is already in progress.");
                    return Next::Stay;
                }
                self.meeting.exported = true;
                return Next::dispatch(Action::MeetingExport(
                    id,
                    if transcript {
                        "meeting-transcript"
                    } else {
                        "meeting-summary"
                    },
                    text,
                ));
            }
            intent => return Next::Use(Do::Meeting(intent)),
        }
        Next::Stay
    }
}

impl App {
    pub(crate) fn recorded_meetings(&mut self, serial: u64, result: Result<Value, String>) {
        let Modal::Tool(page) = &self.modal else {
            return;
        };
        if page
            .detail
            .as_deref()
            .is_none_or(|d| d.meeting.reading != Some(serial) || !d.origin.current(self))
        {
            return;
        }
        let Modal::Tool(page) = &mut self.modal else {
            return;
        };
        let Some(detail) = page.detail.as_deref_mut() else {
            return;
        };
        let state = &mut detail.meeting;
        state.reading = None;
        match result {
            Ok(value) => {
                if let Some(record) = &mut state.record {
                    if value["meeting_id"] != record.id {
                        state.error = Some("This evidence belongs to another recording.".into());
                        return;
                    }
                    record.data = Some(Arc::new(value));
                } else if let Some(rows) = value.as_array().or_else(|| value["meetings"].as_array())
                {
                    state.history = Some(
                        rows.iter()
                            .filter(|row| field(row, "meeting_id").is_some())
                            .cloned()
                            .collect(),
                    );
                } else {
                    state.error = Some("The runtime did not return a meeting list.".into());
                }
            }
            Err(error) => state.error = Some(error),
        }
    }

    pub(super) fn meeting_intent(&mut self, intent: Intent) -> Action {
        let Modal::Tool(page) = &self.modal else {
            return Action::None;
        };
        let Some(detail) = page.detail.as_deref().filter(|d| d.origin.current(self)) else {
            return Action::None;
        };
        let state = &detail.meeting;
        let mut record = state.record.clone();
        let mut jump = None;
        let id = match intent {
            Intent::Engineering(entry) => {
                if let meeting::Entry::Recap(id) = &entry
                    && detail.reviewed_id(self).as_ref() != Some(id)
                {
                    return Action::None;
                }
                meeting::open_review(self, entry);
                return Action::None;
            }
            Intent::Change(Control::Speak, target)
                if state.target(self).as_ref() == Some(&target) && self.meeting.can_speak() =>
            {
                self.remember_page();
                self.modal = Modal::Meeting;
                return Action::None;
            }
            Intent::Chat(target)
                if state.target(self).as_ref() == Some(&target)
                    && !switcher::suppressed(self, &target.session)
                    && self.online =>
            {
                if self.id.as_ref() == Some(&target.session) {
                    return self.show_destination("focus");
                }
                return Action::Switch(target.session);
            }
            Intent::Recording(id) => {
                let Some(entry) = state
                    .history
                    .as_ref()
                    .and_then(|rows| rows.iter().find(|row| row["meeting_id"] == id))
                else {
                    return Action::None;
                };
                record = Some(Record {
                    id,
                    title: field(entry, "title").unwrap_or("Meeting").into(),
                    data: None,
                });
                "recap"
            }
            Intent::Citation(key) => {
                if state
                    .data(self)
                    .and_then(|data| data["segments"].as_array())
                    .is_none_or(|segments| !segments.iter().any(|item| item["id"] == key))
                {
                    self.status("This cited segment is not retained.", true);
                    return Action::None;
                }
                jump = Some(format!("segment:{key}"));
                "transcript"
            }
            Intent::Open(id) => id,
            _ => return Action::None,
        };
        let mut next = Detail::new(self, id);
        next.meeting.source = state.source;
        next.meeting.mic = state.mic;
        next.meeting.audience = state.audience;
        next.meeting.record = record;
        next.selected_key = jump;
        self.remember_page();
        let result = if next
            .meeting
            .record
            .as_ref()
            .is_some_and(|r| r.data.is_none())
        {
            next.read_history(self)
        } else {
            if next.meeting.record.is_none() && next.live_meeting(self).is_some() {
                meeting::inspect(self, id);
            }
            Action::None
        };
        let mut page = super::Page::open(super::Kind::Destination(id));
        page.detail = Some(Box::new(next));
        self.modal = Modal::Tool(Box::new(page));
        result
    }
}
