use super::{App, Command, Content, Detail, Device, Do, PageId, Row, Value, field, json, title};
use crate::{controls, pages::PAGES, target};

pub(crate) fn preference_id(id: PageId) -> &'static str {
    match id {
        PageId::Appearance => "setappearance",
        PageId::Workspace => "setworkspace",
        PageId::Notifications => "setnotifications",
        PageId::Shortcuts => "setshortcuts",
        PageId::Office => "setoffice",
        PageId::Models => "setmodels",
        PageId::Agents => "setagents",
        PageId::Voice => "setvoice",
        PageId::Meetings => "setmeet",
        PageId::LiveControl => "setcontrol",
        PageId::Machine => "setmachine",
        PageId::Integrations => "setintegrations",
        PageId::Privacy => "setprivacy",
        PageId::App => "setapp",
        PageId::Account => "setaccount",
    }
}

pub(super) fn flag(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

pub(super) fn key(app: &App, name: &str) -> String {
    app.keymap
        .label(name, false)
        .map(|label| {
            if label.starts_with('f') && label[1..].chars().all(|c| c.is_ascii_digit()) {
                label.to_uppercase()
            } else {
                label
            }
        })
        .unwrap_or_else(|| "Unbound".into())
}

fn change(label: &str, path: &'static [&'static str], value: &str, next: Value) -> Row {
    Row::new(label, value, Do::Preference(path, next)).key(path.join("."))
}

fn toggle(label: &str, path: &'static [&'static str], on: bool) -> Row {
    change(label, path, flag(on), json!(!on))
}

fn advanced(id: PageId) -> Row {
    Row::new("More options", "Open", Do::Preferences(id))
        .describe("Inspect all controls for this page, including defaults and resets.")
}

impl Device {
    pub(super) fn row(self, app: &App) -> Row {
        let (label, device, guidance) = match self {
            Self::Microphone => (
                "Input",
                "System default",
                "Select the input device in system sound settings. The microphone is not started here.",
            ),
            Self::Output => (
                "Output",
                app.voice.output.as_deref().unwrap_or("System default"),
                "Playback follows this computer’s sound output.",
            ),
        };
        Row::new(label, device, Do::Inspect(Some(self))).describe(guidance)
    }
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    let settings = &app.settings;
    let attention = settings.attention();
    let model = target::model_ref(app);
    let (source, mic) = controls::capture_defaults(app);
    let voice = app.voice.preferences();
    let rows = match detail.id {
        "settings" => {
            let rows = PAGES
                .iter()
                .enumerate()
                .map(|(i, (page, _, _, keywords))| {
                    let id = preference_id(*page);
                    let group = match i {
                        0..=4 => "Preferences",
                        5..=9 => "Intelligence",
                        _ => "System",
                    };
                    Row::link(title(id), group, id).describe(*keywords)
                })
                .collect::<Vec<_>>();
            return Content::new("Settings", rows);
        }
        "setappearance" => vec![
            Row::link("Theme", settings.theme_name(), "themes")
                .describe("Choose dark, light, system, high contrast or monochrome."),
            Row::new(
                "Contrast",
                if settings.theme_name() == "high-contrast" {
                    "High"
                } else {
                    "Standard"
                },
                Do::Preference(
                    &["theme", "name"],
                    json!(if settings.theme_name() == "high-contrast" {
                        "ycoding"
                    } else {
                        "high-contrast"
                    }),
                ),
            )
            .key("contrast"),
            toggle("Motion", &["animations"], settings.animations())
                .describe("Turn off animations and use still indicators."),
            toggle(
                "Landscape motion",
                &["landscape", "motion"],
                settings.landscape("motion"),
            )
            .describe("Pause both scenes. Motion must be on to animate."),
            toggle(
                "Start screen landscape",
                &["landscape", "home"],
                settings.landscape("home"),
            ),
            toggle(
                "Sidebar landscape",
                &["landscape", "sidebar"],
                settings.landscape("sidebar"),
            ),
            toggle(
                "Expanded sidebar",
                &["landscape", "index"],
                settings.landscape("index"),
            ),
            change(
                "Activity rail",
                &["session", "sidebar"],
                flag(!settings.sidebar_hidden()),
                json!(if settings.sidebar_hidden() {
                    "auto"
                } else {
                    "hide"
                }),
            ),
            change(
                "Wrap diffs",
                &["diffs", "wrap"],
                flag(settings.diff_wrap()),
                json!(if settings.diff_wrap() { "none" } else { "word" }),
            ),
        ],
        "setworkspace" => vec![
            Row::link("Default folder", app.session_directory(), "directory").describe(
                "Choose the folder for a new Session. This does not move an existing conversation.",
            ),
            Row::link(
                "Autonomy",
                field(app.approval(), "permissions").unwrap_or("Mode unknown"),
                "autonomy",
            ),
            change(
                "Show tool calls",
                &["session", "grouping"],
                if settings.grouping() {
                    "Grouped"
                } else {
                    "Expanded"
                },
                json!(if settings.grouping() { "none" } else { "auto" }),
            ),
            toggle(
                "File context",
                &["prompt", "editor"],
                settings.file_context(),
            ),
            change(
                "Summarize paste",
                &["prompt", "paste"],
                flag(settings.paste_summary()),
                json!(if settings.paste_summary() {
                    "full"
                } else {
                    "compact"
                }),
            ),
            advanced(PageId::Workspace),
        ],
        "setnotifications" => vec![
            toggle(
                "Needs attention",
                &["attention", "needs_input"],
                attention["needs_input"] != false,
            ),
            toggle(
                "Task finished",
                &["attention", "task_complete"],
                attention["task_complete"] != false,
            ),
            toggle(
                "Sound",
                &["attention", "sound"],
                attention["sound"] != false,
            ),
            change(
                "Private preview",
                &["attention", "show_session_title"],
                flag(attention["show_session_title"] != true),
                json!(attention["show_session_title"] != true),
            )
            .describe("Hide Session titles from system notifications."),
            advanced(PageId::Notifications),
        ],
        "setshortcuts" => vec![
            Row::command("Commands", key(app, "command_search"), Command::Commands)
                .describe("Search commands by name."),
            Row::new("All screens", key(app, "command_list"), Do::Finder)
                .describe("Open screens by name or category."),
            Row::link("Help", key(app, "help_show"), "help"),
            Row::link("Edit binding", "Choose", "binding")
                .describe("Record a chord, unbind it or restore a default."),
        ],
        "setoffice" => vec![
            toggle(
                "Character labels",
                &["office", "labels"],
                settings.office_labels(),
            ),
            toggle(
                "Follow selection",
                &["office", "follow"],
                settings.office_follow(),
            ),
            change(
                "Start view",
                &["office", "start_view"],
                settings.office_start_view(),
                json!(if settings.office_start_view() == "office" {
                    "conversation"
                } else {
                    "office"
                }),
            ),
            Row::link("Open office", "View", "office"),
            advanced(PageId::Office),
        ],
        "setmodels" => vec![
            Row::link(
                "Default model",
                model
                    .and_then(|item| crate::chrome::model_label(item, &app.models, &app.providers))
                    .unwrap_or_else(|| "Auto".into()),
                "models",
            ),
            Row::link(
                "Reasoning",
                model.and_then(|m| field(m, "variant")).unwrap_or("Default"),
                "variants",
            ),
            Row::link("Providers", "Manage", "providers"),
            Row::link("Quotas", "View", "quota"),
            advanced(PageId::Models),
        ],
        "setagents" => vec![
            Row::link(
                "Default role",
                app.current_agent()
                    .unwrap_or_else(|| "No role selected".into()),
                "agents",
            ),
            Row::link(
                "Installed skills",
                if app.skill_catalog.is_empty() {
                    "Inspect".into()
                } else {
                    app.skill_catalog.len().to_string()
                },
                "skills",
            ),
            Row::link("Recall", "Inspect", "recall"),
            advanced(PageId::Agents),
        ],
        "setvoice" => vec![
            Row::link("Persona", voice.persona.label(), "voice")
                .describe("Current voice · Voice route and preview"),
            Device::Microphone.row(app),
            Device::Output.row(app),
            Row::link("Language", voice.locale.label(), "voice"),
            Row::command("Voice preview", app.voice.selected_voice(), Command::Voice)
                .describe("Choose a route and request an audition. No recording starts on entry."),
        ],
        "setmeet" => vec![
            Row::link(
                "Input",
                if source == "meet-tab" {
                    "Meeting tab"
                } else {
                    "System audio"
                },
                "source",
            ),
            toggle("Microphone", &["meeting", "include_mic"], mic)
                .describe("Default for new meetings. No current capture is changed."),
            toggle(
                "Follow latest speech",
                &["meeting", "follow"],
                controls::follow_transcript(app),
            ),
            Row::link("Recaps", "Open", "recaps"),
            advanced(PageId::Meetings),
        ],
        "setcontrol" => vec![
            Row::link("Scope", "Live control", "control"),
            Row::link("Isolated browser", "Open", "browser"),
            Row::link("Permissions", "Review", "setprivacy"),
            advanced(PageId::LiveControl),
        ],
        "setmachine" => vec![
            Row::link("Current device", crate::manage::host(app), "machines"),
            Row::link("Pair device", "Add", "pair"),
            Row::link("Remote access", "Manage", "remote"),
            advanced(PageId::Machine),
        ],
        "setintegrations" => vec![
            Row::go("plugins"),
            Row::go("mcp"),
            Row::link("Chrome", "Connect", "chrome"),
            Row::link("Dots", "Inspect", "dots"),
            advanced(PageId::Integrations),
        ],
        "setprivacy" => vec![
            Row::link(
                "Permissions",
                field(app.approval(), "permissions").unwrap_or("Mode unknown"),
                "autonomy",
            ),
            Row::new(
                "Saved decisions",
                "Review",
                Do::Preferences(PageId::Privacy),
            ),
            change(
                "Private notifications",
                &["attention", "show_session_title"],
                flag(attention["show_session_title"] != true),
                json!(attention["show_session_title"] != true),
            ),
            Row::command(
                "Telemetry",
                if app.online {
                    flag(app.services.telemetry)
                } else {
                    "Offline"
                },
                Command::Telemetry,
            )
            .describe("Change runtime diagnostic data collection."),
        ],
        "setapp" => vec![
            Row::link(
                "Connection",
                if app.online { "Online" } else { "Offline" },
                "status",
            ),
            Row::link("Updates", crate::launch::VERSION, "update"),
            Row::link(
                "Start source",
                controls::backend::saved(settings).label(),
                "start",
            ),
            Row::go("debug"),
            advanced(PageId::App),
        ],
        "setaccount" => vec![
            Row::link("Account", "Manage", "account"),
            Row::link("Workspace invitation", "Open", "invite"),
            Row::link("Pair device", "Add", "pair"),
        ],
        "themes" => {
            let mut rows = vec![
                Row::new("Trace", "Dark", Do::Theme("ycoding", "dark")),
                Row::new("Paper", "Light", Do::Theme("ycoding", "light")),
                Row::new("Contrast", "High", Do::Theme("high-contrast", "dark")),
                Row::new("No color", "Mono", Do::Theme("monochrome", "dark")),
                Row::new("Follow system", "Auto", Do::Theme("ycoding", "system")),
            ];
            rows.extend(
                crate::theme::names()
                    .filter(|name| !matches!(*name, "ycoding" | "high-contrast" | "monochrome"))
                    .map(|name| {
                        Row::new(
                            name,
                            if name == settings.theme_name() {
                                "Current"
                            } else {
                                "Choose"
                            },
                            Do::Preference(&["theme", "name"], json!(name)),
                        )
                    }),
            );
            return Content::new(
                format!("{} · {}", settings.theme_name(), crate::system::mode(app)),
                rows,
            );
        }
        _ => return Content::new("Choose a key combination.", [Row::go("setshortcuts")]),
    };
    Content::new("Settings", rows)
}

impl Detail {
    pub(super) fn preference(&mut self, app: &mut App, path: &[&str], value: Value) {
        if let Err(error) = app.settings.update(path, value) {
            self.fail(format!("Could not save: {error}"));
            return;
        }
        if path == ["session", "sidebar"] {
            app.rail.hidden = app.settings.sidebar_hidden();
            app.rail.changes = None;
            app.rail.open = !app.rail.hidden;
        }
        self.notice = Some(("Saved".into(), false));
    }

    pub(super) fn theme(&mut self, app: &mut App, name: &str, mode: &str) {
        if let Err(error) = app.settings.update_theme(name, mode) {
            self.fail(format!("Could not save: {error}"));
            return;
        }
        app.history.preview = None;
        self.notice = Some((format!("Saved · {name} · {mode}"), false));
    }
}
