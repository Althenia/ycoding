use super::{Controls, DISCONNECTED, Page, RECHECK, Read, Row, Topic, data, go_page, job};
use crate::{
    account::{Body, note},
    pages::PageId,
    palette::Command,
    services::{Next, Request},
    session::App,
    settings::Settings,
};
use serde_json::{Value, json};
use ycoding_client::Scope;

const NO_SWITCH: &str = "Not available";

fn switch(on: bool) -> String {
    if on { "[✓]" } else { "[ ]" }.into()
}

fn stored<'a>(value: &'a str, choices: &[(&str, &'a str)]) -> &'a str {
    choices
        .iter()
        .find(|(key, _)| *key == value)
        .map_or(value, |(_, label)| *label)
}

fn setting(app: &App, path: &[&str]) -> Value {
    path.iter()
        .fold(app.settings.snapshot(), |value, key| value[*key].clone())
}

fn text_setting(app: &App, path: &[&str], default: &str) -> String {
    setting(app, path).as_str().unwrap_or(default).to_owned()
}

fn flag(app: &App, path: &[&str], default: bool) -> bool {
    setting(app, path).as_bool().unwrap_or(default)
}

impl Page<'_> {
    fn setting(
        &mut self,
        row: Row,
        selected: usize,
        label: &str,
        value: impl Into<String>,
        description: impl Into<String>,
    ) {
        let at = self.rows.len();
        self.body.push(Body::Setting(
            label.into(),
            description.into(),
            value.into(),
            at == selected,
        ));
        self.rows.push(row);
    }

    fn fact(&mut self, label: &str, value: impl Into<String>, reason: &str) {
        self.body.push(Body::Setting(
            label.into(),
            reason.into(),
            value.into(),
            false,
        ));
    }

    fn section(&mut self, title: &'static str) {
        if !self.body.is_empty() {
            self.body.push(Body::Gap);
        }
        self.body.push(Body::Heading(title));
    }

    fn related(&mut self, at: usize, links: &[(&str, Row)]) {
        self.section("Related pages");
        for (label, row) in links {
            self.choice(row.clone(), at, *label, "›");
        }
    }
}

fn defaults<'a>(app: &App, controls: &'a Controls) -> Option<&'a Value> {
    match &controls.defaults {
        Read::Ready(value) if app.online => Some(data(value)),
        _ => None,
    }
}

pub(super) fn read_defaults(controls: &mut Controls) -> Request {
    let (serial, request) = job(
        Topic::Defaults,
        "autonomyDefaults.get",
        Scope::Machine,
        json!({"query":{"includeExecution":true}}),
    );
    controls.defaults = Read::Loading(serial);
    request
}

pub(super) fn read_switches(controls: &mut Controls) -> Request {
    let (serial, request) = job(
        Topic::Switches,
        "integration.switches.get",
        Scope::Global,
        json!({}),
    );
    controls.switches = Read::Loading(serial);
    request
}

fn global(app: &App) -> Option<Settings> {
    if app.remote_runtime {
        return None;
    }
    let directory = app.settings.directory()?;
    let file = ["ycoding.jsonc", "ycoding.json"]
        .into_iter()
        .map(|name| directory.join(name))
        .find(|file| file.exists())
        .unwrap_or_else(|| directory.join("ycoding.json"));
    Some(Settings::read(Some(file)))
}

fn primaries(app: &App) -> Vec<String> {
    app.agents
        .iter()
        .filter(|agent| agent["mode"] != "subagent" && agent["hidden"] != true)
        .filter_map(|agent| agent["id"].as_str().map(str::to_owned))
        .collect()
}

fn installed() -> Option<String> {
    let directory = std::env::current_exe().ok()?.parent()?.to_owned();
    let receipt = std::fs::read_to_string(directory.join(".ycoding-native-release")).ok()?;
    receipt.split_whitespace().next().map(str::to_owned)
}

fn rollback_kept() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        exe.parent()
            .is_some_and(|directory| directory.join(".ycoding-rollback-manifest").exists())
    })
}

fn reset_row(page: &mut Page<'_>, at: usize, label: &str, about: &str) {
    page.section("Reset");
    page.setting(Row::Reset, at, label, "↵", about);
}

pub(super) fn build(app: &App, controls: &Controls, id: PageId, page: &mut Page<'_>) {
    let at = controls.selected;
    page.hint = "↑↓ select · enter change or open · tab pages · / search · esc back".into();
    match id {
        PageId::Appearance => appearance(app, at, page),
        PageId::Workspace => workspace(app, controls, at, page),
        PageId::Notifications => notifications(app, at, page),
        PageId::Office => {
            page.title = "Office";
            page.section("This machine");
            for (label, key, about) in [
                (
                    "Character labels",
                    "labels",
                    "Names beside roles and states.",
                ),
                (
                    "Follow selected",
                    "follow",
                    "Keep the floor on the selected agent.",
                ),
            ] {
                let on = flag(app, &["office", key], true);
                page.setting(Row::Flag("office", key, true), at, label, switch(on), about);
            }
            page.setting(
                Row::Cycle(&["office", "start_view"], &["conversation", "office"]),
                at,
                "Start view",
                stored(
                    &text_setting(app, &["office", "start_view"], "conversation"),
                    &[("conversation", "Conversation"), ("office", "Office")],
                )
                .to_owned(),
                "Default workspace view.",
            );
            page.setting(
                Row::Cycle(&["office", "bubbles"], &["off", "status", "excerpt"]),
                at,
                "Speech bubbles",
                stored(
                    &text_setting(app, &["office", "bubbles"], "status"),
                    &[
                        ("off", "Off"),
                        ("status", "Status"),
                        ("excerpt", "Completed text"),
                    ],
                )
                .to_owned(),
                "What a character says on the floor.",
            );
            page.setting(
                Row::Cycle(&["office", "quality"], &["standard", "battery"]),
                at,
                "Rendering quality",
                stored(
                    &text_setting(app, &["office", "quality"], "standard"),
                    &[("standard", "Standard"), ("battery", "Battery saver")],
                )
                .to_owned(),
                "Animations or a static floor.",
            );
            page.related(at, &[("Open Office floor", Row::Leave(Leave::Office))]);
            reset_row(
                page,
                at,
                "Reset Office",
                "Default view, labels, follow, bubbles and quality.",
            );
        }
        PageId::Shortcuts => {
            page.title = "Keyboard shortcuts";
            page.section("This machine");
            page.setting(
                Row::Leave(Leave::Shortcuts),
                at,
                "Terminal shortcuts",
                "›",
                "Record, unbind and reset keys.",
            );
            let macos = cfg!(target_os = "macos");
            for (section, keys) in [
                (
                    "Workspace",
                    &[
                        ("All screens", "command_list"),
                        ("Commands", "command_search"),
                        ("New session", "session_new"),
                        ("Focus view", "view_focus"),
                    ][..],
                ),
                ("Live Control", &[("Stop immediately", "session_interrupt")]),
            ] {
                page.section(section);
                for (label, name) in keys {
                    let chords = app.keymap.platform(name, macos);
                    page.fact(
                        label,
                        if chords.is_empty() {
                            "Unbound".to_owned()
                        } else {
                            chords
                        },
                        "",
                    );
                }
            }
        }
        PageId::Voice => {
            page.title = "Voice & audio";
            page.section("This machine");
            page.setting(
                Row::Leave(Leave::Voice),
                at,
                "Voice route and preview",
                "›",
                "Choose the route and preview a voice.",
            );
            let preferences = app.voice.preferences();
            page.section("Current voice");
            page.fact(
                "Persona",
                preferences.persona.label(),
                "For voice chat and Live Control.",
            );
            page.fact(
                "Sounds",
                preferences.cue.label(),
                "Start, pause and end cues.",
            );
            page.section("Output");
            page.fact(
                "Output device",
                "System default",
                "Uses the system audio route.",
            );
        }
        PageId::LiveControl => live_control(app, at, page),
        PageId::Models => models(app, at, page),
        PageId::Agents => agents(app, at, page),
        PageId::Integrations => integrations(app, controls, at, page),
        PageId::App => diagnostics(app, controls, at, page),
        PageId::Meetings | PageId::Machine | PageId::Privacy | PageId::Account => {}
    }
}

fn notifications(app: &App, at: usize, page: &mut Page<'_>) {
    page.title = "Notifications";
    let settings = app.settings.attention();
    page.section("Attention");
    for (label, key, about) in [
        ("Attention alerts", "enabled", ""),
        (
            "Needs your input",
            "needs_input",
            "Questions and decisions waiting for you.",
        ),
        ("Task complete", "task_complete", ""),
        ("Task failed", "task_failed", ""),
    ] {
        page.setting(
            Row::Flag("attention", key, true),
            at,
            label,
            switch(settings[key] != false),
            about,
        );
    }
    page.section("Delivery");
    page.setting(
        Row::Flag("attention", "sound", true),
        at,
        "Attention sound",
        switch(settings["sound"] != false),
        "",
    );
    page.setting(
        Row::Cycle(&["attention", "cue"], &["event", "glass", "felt"]),
        at,
        "Audio cue",
        match settings["cue"].as_str() {
            Some("glass") => "Glass",
            Some("felt") => "Felt",
            _ => "Event",
        },
        "",
    );
    page.setting(
        Row::Flag("attention", "notifications", true),
        at,
        "System alerts",
        switch(settings["notifications"] != false),
        "Show alerts outside YCoding. Allow them in system settings.",
    );
    page.setting(
        Row::Flag("attention", "show_session_title", false),
        at,
        "Notification content",
        if settings["show_session_title"] == true {
            "Include text"
        } else {
            "Status only"
        },
        "Include text may show the Session title on the lock screen.",
    );
    page.setting(
        Row::Page(PageId::Voice),
        at,
        "Voice & audio",
        "›",
        "Preview or change alert sounds.",
    );
    page.section("Related pages");
    page.setting(
        Row::Run(Command::Reviews),
        at,
        "Notifications inbox",
        "›",
        "",
    );
    let reset = at == page.rows.len();
    page.body.insert(0, Body::HeaderReset(reset));
    page.rows.push(Row::Reset);
    if reset {
        page.hint = "enter: all alerts on · event sounds · status only · esc back".into();
    } else if at == 0 {
        page.hint = "↑ reset · ↓ next · enter toggle master · tab · / search · esc".into();
    }
}

fn live_control(app: &App, at: usize, page: &mut Page<'_>) {
    page.title = "Live Control";
    page.section("Control pill");
    for (label, about) in [
        ("Pill position", "The pill belongs to the desktop app."),
        ("Pause when I take over", "Set it in the desktop app."),
        ("Screen highlights", "A terminal cannot draw on the screen."),
    ] {
        page.fact(label, NO_SWITCH, about);
    }
    let chords = app
        .keymap
        .platform("session_interrupt", cfg!(target_os = "macos"));
    page.fact(
        "Stop immediately",
        if chords.is_empty() {
            "Unbound".to_owned()
        } else {
            chords
        },
        "",
    );
    page.section("On this Mac");
    page.setting(
        Row::Page(PageId::Privacy),
        at,
        "System access",
        "›",
        "Accessibility, screen capture and microphone.",
    );
    page.setting(
        Row::Run(Command::Interaction),
        at,
        "Open Live Control",
        "›",
        "Status and controls for this Session.",
    );
    page.related(
        at,
        &[("Browser targets", Row::Run(Command::IsolatedBrowser))],
    );
}

fn appearance(app: &App, at: usize, page: &mut Page<'_>) {
    page.title = "Appearance";
    page.section("Theme");
    page.setting(
        Row::Cycle(&["theme", "mode"], &["system", "dark", "light"]),
        at,
        "Color mode",
        stored(
            &text_setting(app, &["theme", "mode"], "system"),
            &[("system", "System"), ("dark", "Dark"), ("light", "Light")],
        ),
        "System follows the terminal's light or dark report.",
    );
    page.setting(
        Row::Run(Command::Themes),
        at,
        "Theme and accent",
        app.settings.theme_name().to_owned(),
        "Colour themes.",
    );
    page.setting(
        Row::Cycle(
            &["theme", "accent"],
            &["theme", "cyan", "violet", "rose", "orange"],
        ),
        at,
        "Accent color",
        stored(
            app.settings.accent(),
            &[
                ("theme", "Theme"),
                ("cyan", "Cyan"),
                ("violet", "Violet"),
                ("rose", "Rose"),
                ("orange", "Orange"),
            ],
        ),
        "Selected controls and highlights.",
    );
    page.section("Interface");
    page.setting(
        Row::Cycle(&["appearance", "density"], &["comfortable", "compact"]),
        at,
        "Density",
        if app.settings.compact() {
            "Compact"
        } else {
            "Comfortable"
        },
        "Compact leaves fewer blank lines between rows.",
    );
    page.fact(
        "Text size",
        "Terminal font",
        "The terminal program sets text size; change it in its settings.",
    );
    page.setting(
        Row::Flag("animations", "", true),
        at,
        "Motion",
        switch(app.settings.animations()),
        "Spinners, shimmer and intro.",
    );
    page.setting(
        Row::Cycle(&["session", "sidebar"], &["auto", "hide"]),
        at,
        "Side panel",
        stored(
            &text_setting(app, &["session", "sidebar"], "auto"),
            &[("auto", "Auto"), ("hide", "Hidden")],
        ),
        "Auto shows the Session panel when it fits.",
    );
    page.setting(
        Row::Cycle(&["session", "sidebar_side"], &["right", "left"]),
        at,
        "Panel position",
        if app.settings.panel_left() {
            "Left"
        } else {
            "Right"
        },
        "Where the Session panel docks.",
    );
    page.setting(
        Row::Cycle(&["office", "start_view"], &["conversation", "office"]),
        at,
        "Open at launch",
        stored(
            app.settings.office_start_view(),
            &[("conversation", "Conversation"), ("office", "Office")],
        ),
        "View shown when YCoding starts.",
    );
    page.section("Reset");
    page.setting(
        Row::Reset,
        at,
        "Reset appearance",
        "↵",
        "System colors, comfortable, motion on, side panel auto, conversation at launch.",
    );
}

fn workspace(app: &App, controls: &Controls, at: usize, page: &mut Page<'_>) {
    page.title = "Workspace";
    page.section("Session defaults · every new Session");
    match defaults(app, controls) {
        Some(value) => {
            for (label, key) in [
                ("Permissions", "permissions"),
                ("Guardrails", "guardrails"),
                ("Answers", "answers"),
            ] {
                page.setting(
                    Row::Default(key),
                    at,
                    label,
                    stored(
                        value[key].as_str().unwrap_or("manual"),
                        &[
                            ("manual", "Manual"),
                            ("approve_for_me", "Approve for me"),
                            ("auto", "Auto"),
                        ],
                    ),
                    "Autonomy mode new Sessions start in.",
                );
            }
            let sandboxed = value["execution"].as_str() != Some("full_access");
            page.setting(
                Row::Default("execution"),
                at,
                "Sandbox",
                switch(sandboxed),
                "Isolate commands from the host.",
            );
        }
        None => {
            let reason = match &controls.defaults {
                Read::Failed(message) => format!("Could not read defaults: {message}"),
                _ if !app.online => DISCONNECTED.into(),
                _ => "Reading from the runtime…".into(),
            };
            page.fact("Autonomy and Sandbox", "Unknown", &reason);
        }
    }
    page.section("This Session · live");
    if app.id.is_some() {
        let approval = app.approval();
        page.setting(
            Row::Run(Command::Approval),
            at,
            "Autonomy",
            approval["permissions"]
                .as_str()
                .unwrap_or("Unknown")
                .replace('_', " "),
            "Permission mode of this Session.",
        );
        page.setting(
            Row::Run(Command::Sandbox),
            at,
            "Command sandbox",
            crate::chrome::execution_label(approval),
            "Execution mode of this Session.",
        );
        page.setting(
            Row::Run(Command::GoalSet),
            at,
            "Session goal",
            app.autonomy["goal"]["text"]
                .as_str()
                .unwrap_or("None")
                .to_owned(),
            "Update the current objective.",
        );
    } else {
        page.fact(
            "Autonomy and goal",
            NO_SWITCH,
            "Open a Session to change them.",
        );
    }
    page.section("Conversation");
    page.setting(
        Row::Cycle(&["session", "grouping"], &["auto", "none"]),
        at,
        "Tool calls",
        if app.settings.grouping() {
            "Grouped"
        } else {
            "Separate"
        },
        "Group related activity in the transcript.",
    );
    page.setting(
        Row::Cycle(&["prompt", "paste"], &["compact", "full"]),
        at,
        "Collapse long pastes",
        if app.settings.paste_summary() {
            "Collapsed"
        } else {
            "In full"
        },
        "Large text stays editable.",
    );
    page.setting(
        Row::Page(PageId::Models),
        at,
        "Model & reasoning",
        "›",
        "Use your own model and variant.",
    );
    page.related(
        at,
        &[
            ("Session library", Row::Run(Command::Sessions)),
            ("Pending messages", Row::Run(Command::Pending)),
        ],
    );
    page.setting(
        Row::Reset,
        at,
        "Reset workspace",
        "↵",
        "Manual autonomy, sandbox on, grouped tool calls, collapsed pastes.",
    );
}

fn models(app: &App, at: usize, page: &mut Page<'_>) {
    page.title = "Models & providers";
    page.section("This Session · live");
    let model = &app.transcript.info["model"];
    let part = |key: &str, missing: &str| model[key].as_str().unwrap_or(missing).to_owned();
    if app.id.is_some() {
        let name = match (model["providerID"].as_str(), model["id"].as_str()) {
            (Some(provider), Some(id)) => crate::chrome::model_id_label(provider, id),
            _ => "Auto".into(),
        };
        page.setting(
            Row::Run(Command::Models),
            at,
            "Model",
            name,
            "Independent of the selected voice.",
        );
        page.setting(
            Row::Run(Command::Variants),
            at,
            "Reasoning",
            part("variant", "Default"),
            "Effort for the active model.",
        );
        page.setting(
            Row::Run(Command::Models),
            at,
            "Provider profile",
            part("profile", "Provider default"),
            "Profile used for new requests.",
        );
    } else {
        page.fact("Model", NO_SWITCH, "Open a Session to choose its model.");
    }
    page.section("Usage · runtime");
    page.setting(
        Row::Quota,
        at,
        "Refresh provider quotas",
        crate::services::quota_refresh_footer(&app.services),
        "Refresh in the background.",
    );
    page.setting(
        Row::Run(Command::Usage),
        at,
        "Usage & limits",
        "›",
        "Spend and provider quotas.",
    );
    page.related(
        at,
        &[
            ("Provider registry", Row::Run(Command::Connect)),
            ("Provider accounts", Row::Run(Command::Connect)),
            (
                "Profile & effort",
                Row::Run(Command::Tool(crate::tool_page::Kind::Profile)),
            ),
        ],
    );
}

fn agents(app: &App, at: usize, page: &mut Page<'_>) {
    page.title = "Agents & skills";
    page.section("This Session · live");
    if app.id.is_some() {
        page.setting(
            Row::Run(Command::Agents),
            at,
            "Agent",
            app.current_agent().unwrap_or_else(|| "Unknown".into()),
            "Agent that answers the next prompt.",
        );
    } else {
        page.fact("Agent", NO_SWITCH, "Open a Session to choose its agent.");
    }
    page.section("Global defaults · ycoding.json");
    match global(app) {
        Some(config) => {
            let value = config.snapshot();
            page.setting(
                Row::DefaultAgent,
                at,
                "Default agent",
                value["default_agent"].as_str().unwrap_or("god").to_owned(),
                "Agent for new Sessions; a project file can override it.",
            );
            page.setting(
                Row::Global("capabilities", "skills"),
                at,
                "Skill activation",
                switch(value["capabilities"]["skills"]["enabled"] != false),
                "Offer skills to Sessions.",
            );
            page.setting(
                Row::Global("memory", "enabled"),
                at,
                "Project memory",
                switch(value["memory"]["enabled"] != false),
                "Memory recall and writes.",
            );
        }
        None => page.fact(
            "Agent, skill and memory defaults",
            "Unknown",
            "They live in the runtime machine's ycoding.json, which this terminal cannot reach.",
        ),
    }
    page.section("Team");
    page.choice(Row::Run(Command::Swarm), at, "Team tree", "›");
    page.choice(Row::Page(PageId::Workspace), at, "Workspace", "›");
    page.related(
        at,
        &[
            ("Skills", Row::Run(Command::Skills)),
            ("Skill conflict", Row::Run(Command::SessionSkills)),
            (
                "Cue & Recall",
                Row::Run(Command::Tool(crate::tool_page::Kind::Recall)),
            ),
            ("Session memory", Row::Run(Command::SessionMemory)),
        ],
    );
    reset_row(
        page,
        at,
        "Reset agents and skills",
        "God agent, skills and memory on.",
    );
}

fn integrations(app: &App, controls: &Controls, at: usize, page: &mut Page<'_>) {
    page.title = "Integrations";
    page.section("Connections · runtime");
    if !app.online {
        page.body.push(note(DISCONNECTED));
        return;
    }
    let connected = app
        .mcp
        .iter()
        .filter(|server| server["status"]["status"] == "connected")
        .count();
    match &controls.switches {
        Read::Ready(value) => {
            for (label, key, about) in [
                ("Plugins", "plugins", "Expose tools from enabled plugins."),
                (
                    "MCP",
                    "mcpServers",
                    "Allow configured servers in the workspace.",
                ),
            ] {
                let on = data(value)[key] == true;
                page.setting(Row::Switch(key), at, label, switch(on), about);
            }
        }
        Read::Failed(message) => page.fact(
            "Plugin and MCP switches",
            "Unknown",
            &format!("Could not read them: {message}"),
        ),
        _ => page.fact(
            "Plugin and MCP switches",
            "Unknown",
            "Reading from the runtime…",
        ),
    }
    page.setting(
        Row::Run(Command::Plugins),
        at,
        "Installed plugins",
        "›",
        "Plugins the runtime loaded.",
    );
    page.setting(
        Row::Run(Command::Mcp),
        at,
        "MCP servers",
        format!("{connected} of {} connected", app.mcp.len()),
        "Connect or disconnect each server.",
    );
    page.setting(
        Row::Run(Command::Dots),
        at,
        "Dots",
        "›",
        "Connection and access.",
    );
    page.section("Browser");
    page.fact(
        "Browser profile",
        "Isolated",
        "A terminal Session cannot use your current browser profile.",
    );
    page.setting(
        Row::Page(PageId::Privacy),
        at,
        "Saved permissions",
        "›",
        "Review access on this device.",
    );
    page.related(at, &[("Provider accounts", Row::Run(Command::Connect))]);
    reset_row(page, at, "Reset integrations", "Plugins and MCP on.");
}

fn diagnostics(app: &App, controls: &Controls, at: usize, page: &mut Page<'_>) {
    page.title = "App & diagnostics";
    page.section("App");
    page.fact("App mode", "Terminal", "This is the terminal app.");
    page.fact(
        "Version",
        crate::launch::VERSION,
        "Version of this terminal build.",
    );
    page.fact(
        "Runtime",
        if app.online {
            "Connected"
        } else {
            "Disconnected"
        },
        app.services
            .backend
            .as_deref()
            .unwrap_or("The backend is not reported."),
    );
    match app.settings.directory().map(crate::updates::checks) {
        Some(on) => page.setting(
            Row::Updates,
            at,
            "Update checks",
            switch(on),
            "Check for a new version at start.",
        ),
        None => page.fact(
            "Update checks",
            "Unknown",
            "No configuration directory is available.",
        ),
    }
    page.fact(
        "Installed build",
        installed().unwrap_or_else(|| "Not recorded".into()),
        "From the updater's install receipt.",
    );
    let record = std::env::var_os("HOME")
        .and_then(|home| {
            ycoding_schema::update_record::Record::read(
                &std::path::Path::new(&home).join(".ycoding/bin"),
            )
        })
        .unwrap_or_default();
    let state = match &app.updates {
        crate::updates::Updates::Available(_) => "Update available",
        crate::updates::Updates::Installing(_) => "Installing",
        crate::updates::Updates::Installed(_) => "Waiting for restart",
        crate::updates::Updates::Checking { .. } => "Checking",
        _ if rollback_kept() => "Waiting for restart",
        _ => "No pending update",
    };
    let not_recorded = || "Not recorded".to_owned();
    page.fact(
        "Available build",
        record.available.clone().unwrap_or_else(not_recorded),
        "From the updater's last check.",
    );
    page.fact(
        "Last check",
        record.last_checked_at.map_or_else(not_recorded, |at| {
            let minutes = ycoding_schema::update_record::now_ms().saturating_sub(at) / 60_000;
            format!("{minutes} min ago")
        }),
        "From the updater's last check.",
    );
    page.fact(
        "Progress",
        record
            .progress(ycoding_schema::update_record::now_ms())
            .map_or_else(not_recorded, |percent| format!("{percent}%")),
        "From a running update.",
    );
    page.fact(
        "Update state",
        state,
        "The previous build is kept until the new runtime is ready.",
    );
    page.fact(
        "Failed or rolled back",
        record.failure().unwrap_or("Not recorded"),
        "From the updater's last result.",
    );
    page.setting(
        Row::Run(Command::Update),
        at,
        "Check for update now",
        "›",
        "Look for a new version.",
    );
    page.section("Diagnostics");
    page.setting(
        Row::Connection,
        at,
        "Connection details",
        switch(controls.details),
        "Show where this window is connected.",
    );
    if controls.details {
        page.body
            .push(Body::Field("Location", app.location.directory.to_string()));
        page.body.push(Body::Field(
            "Backend",
            app.services
                .backend
                .clone()
                .unwrap_or_else(|| "Unknown".into()),
        ));
        page.body.push(Body::Field(
            "Session",
            app.id.clone().unwrap_or_else(|| "None".into()),
        ));
    }
    page.related(
        at,
        &[
            ("Machine status", Row::Page(PageId::Machine)),
            ("Privacy & permissions", Row::Page(PageId::Privacy)),
            ("Status", Row::Run(Command::Status)),
            ("Debug information", Row::Run(Command::Debug)),
        ],
    );
    reset_row(
        page,
        at,
        "Reset app",
        "Update checks on, connection details off.",
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leave {
    Office,
    Shortcuts,
    Voice,
}

fn save(app: &mut App, controls: &mut Controls, path: &[&str], value: Value) {
    if let Err(error) = app.settings.update(path, value) {
        controls.notice = Some(format!("Could not save: {error}"));
    }
}

fn set_default(app: &App, controls: &mut Controls, payload: Value) -> Next {
    if !app.online {
        controls.notice = Some(RECHECK.into());
        return Next::None;
    }
    let (serial, request) = job(
        Topic::DefaultsSaved,
        "autonomyDefaults.set",
        Scope::Machine,
        json!({"payload": payload}),
    );
    controls.defaults = Read::Loading(serial);
    Next::Requests(vec![request])
}

pub(super) fn activate(app: &mut App, controls: &mut Controls, row: Row) -> (bool, Next) {
    let confirmed = std::mem::take(&mut controls.confirm_access);
    match row {
        Row::Flag(group, key, default) => {
            let path: &[&str] = if key.is_empty() {
                &[group]
            } else {
                &[group, key]
            };
            let on = flag(app, path, default);
            save(app, controls, path, json!(!on));
        }
        Row::Cycle(path, values) => {
            let now = setting(app, path);
            let at = now
                .as_str()
                .and_then(|now| values.iter().position(|value| *value == now))
                .unwrap_or(0);
            save(app, controls, path, json!(values[(at + 1) % values.len()]));
        }
        Row::Default(key) => {
            let Some(current) = defaults(app, controls).map(|value| value[key].clone()) else {
                return (true, Next::None);
            };
            let next = match (key, current.as_str()) {
                ("execution", Some("full_access")) => "sandboxed",
                ("execution", _) if !confirmed => {
                    controls.confirm_access = true;
                    controls.notice = Some(
                        "Press enter again: new Sessions will run commands without a sandbox."
                            .into(),
                    );
                    return (true, Next::None);
                }
                ("execution", _) => "full_access",
                (_, Some("approve_for_me")) => "auto",
                (_, Some("auto")) => "manual",
                _ => "approve_for_me",
            };
            controls.notice = None;
            return (true, set_default(app, controls, json!({(key): next})));
        }
        Row::Reset => return (true, reset(app, controls)),
        Row::Switch(key) => {
            let Read::Ready(value) = &controls.switches else {
                return (true, Next::None);
            };
            let on = data(value)[key] == true;
            return (true, set_switches(app, controls, json!({(key): !on})));
        }
        Row::DefaultAgent => {
            let agents = primaries(app);
            if let Some(mut config) = global(app)
                && !agents.is_empty()
            {
                let now = config.snapshot()["default_agent"]
                    .as_str()
                    .unwrap_or("god")
                    .to_owned();
                let next = agents
                    .iter()
                    .position(|agent| *agent == now)
                    .map_or(0, |at| (at + 1) % agents.len());
                write_global(
                    controls,
                    &mut config,
                    &["default_agent"],
                    json!(agents[next]),
                );
            }
        }
        Row::Global(group, key) => {
            if let Some(mut config) = global(app) {
                if group == "capabilities" {
                    let on = config.snapshot()[group][key]["enabled"] != false;
                    write_global(controls, &mut config, &[group, key, "enabled"], json!(!on));
                } else {
                    let on = config.snapshot()[group][key] != false;
                    write_global(controls, &mut config, &[group, key], json!(!on));
                }
            }
        }
        Row::Updates => {
            if let Some(directory) = app.settings.directory() {
                let next = !crate::updates::checks(directory);
                if let Err(error) = crate::updates::set_checks(directory, next) {
                    controls.notice = Some(format!("Could not save: {error}"));
                }
            }
        }
        Row::Connection => controls.details = !controls.details,
        Row::Quota => return (true, crate::services::quota_step(app, 1)),
        Row::Run(command) => return (false, Next::Command(command)),
        Row::Leave(Leave::Office) => return (false, Next::Office),
        Row::Leave(Leave::Shortcuts) => return (false, Next::Shortcuts),
        Row::Leave(Leave::Voice) => return (false, Next::Voice),
        Row::Page(id) => return (true, go_page(app, controls, id)),
        _ => {}
    }
    (true, Next::None)
}

fn write_global(controls: &mut Controls, config: &mut Settings, path: &[&str], value: Value) {
    controls.notice = Some(match config.update(path, value) {
        Ok(()) => "Saved to the global ycoding.json.".into(),
        Err(error) => format!("Could not save: {error}"),
    });
}

fn set_switches(app: &App, controls: &mut Controls, payload: Value) -> Next {
    if !app.online {
        controls.notice = Some(RECHECK.into());
        return Next::None;
    }
    let (serial, request) = job(
        Topic::SwitchesSaved,
        "integration.switches.set",
        Scope::Global,
        json!({"payload": payload}),
    );
    controls.switches = Read::Loading(serial);
    Next::Requests(vec![request])
}

fn reset(app: &mut App, controls: &mut Controls) -> Next {
    match super::page_id(controls.view) {
        PageId::Appearance => {
            for (path, value) in [
                (&["theme", "mode"][..], json!("system")),
                (&["appearance", "density"][..], json!("comfortable")),
                (&["animations"][..], json!(true)),
                (&["session", "sidebar"][..], json!("auto")),
                (&["office", "start_view"][..], json!("conversation")),
            ] {
                save(app, controls, path, value);
            }
            Next::None
        }
        PageId::Workspace => {
            save(app, controls, &["session", "grouping"], json!("auto"));
            save(app, controls, &["prompt", "paste"], json!("compact"));
            set_default(
                app,
                controls,
                json!({"permissions":"manual","guardrails":"manual","answers":"manual","execution":"sandboxed"}),
            )
        }
        PageId::Notifications => {
            for key in [
                "enabled",
                "needs_input",
                "task_complete",
                "task_failed",
                "notifications",
                "sound",
            ] {
                save(app, controls, &["attention", key], json!(true));
            }
            save(app, controls, &["attention", "cue"], json!("event"));
            save(
                app,
                controls,
                &["attention", "show_session_title"],
                json!(false),
            );
            Next::None
        }
        PageId::Office => {
            for key in ["labels", "follow"] {
                save(app, controls, &["office", key], json!(true));
            }
            for (key, value) in [
                ("start_view", "conversation"),
                ("bubbles", "status"),
                ("quality", "standard"),
            ] {
                save(app, controls, &["office", key], json!(value));
            }
            Next::None
        }
        PageId::Integrations => {
            set_switches(app, controls, json!({"plugins":true,"mcpServers":true}))
        }
        PageId::Agents => {
            if let Some(mut config) = global(app) {
                write_global(controls, &mut config, &["default_agent"], json!("god"));
                write_global(
                    controls,
                    &mut config,
                    &["capabilities", "skills", "enabled"],
                    json!(true),
                );
                write_global(controls, &mut config, &["memory", "enabled"], json!(true));
            }
            Next::None
        }
        PageId::App => {
            controls.details = false;
            if let Some(directory) = app.settings.directory()
                && let Err(error) = crate::updates::set_checks(directory, true)
            {
                controls.notice = Some(format!("Could not save: {error}"));
            }
            Next::None
        }
        _ => Next::None,
    }
}
