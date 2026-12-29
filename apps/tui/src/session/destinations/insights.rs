use super::{
    Action, App, Command, Content, Detail, Do, Modal, Next, Row, Value, actions_goal, field,
    fingerprint,
};
use crate::{account::Start, completion, cycle, files, manage, target, updates::Updates};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Provider(String),
    Variant(Value, Option<String>),
    Skill(String),
    Source(String),
    Draft(String),
    RefreshSkills,
    Remote,
    RefreshRemote,
}

fn action(label: impl Into<String>, value: impl Into<String>, intent: Intent) -> Row {
    Row::new(label, value, Do::Insights(intent))
}

fn route(app: &App) -> Option<Value> {
    let mut model = target::model(app)?;
    let id = field(&model, "id")
        .or_else(|| field(&model, "modelID"))?
        .to_owned();
    field(&model, "providerID")?;
    model["modelID"] = Value::String(id);
    Some(model)
}

fn variants(app: &App) -> Content {
    let mut rows = Vec::new();
    let mut note = "Choose a model to see its reasoning options.".to_owned();
    if let Some(model) = route(app) {
        let current = field(&model, "variant");
        let values = cycle::variants(app, &model);
        let label = crate::chrome::model_label(&model, &app.models, &app.providers)
            .unwrap_or_else(|| "Selected model".into());
        note = if let Some(error) = app.model_switch_problem() {
            error.to_owned()
        } else if !app.online {
            "Offline · reconnect to change the variant".into()
        } else if !app.catalog.ready {
            "Loading model catalog…".into()
        } else if values.is_empty() {
            format!("{label} · no variants advertised")
        } else if app.id.is_some() && app.preferred_models.contains_key(&app.id) {
            format!("{label} · waiting for the runtime")
        } else {
            format!("Reasoning effort · {label}")
        };
        for value in values {
            let selected = current == Some(&value);
            rows.push(action(
                value.clone(),
                if selected { "Selected" } else { "Choose" },
                Intent::Variant(model.clone(), Some(value)),
            ));
        }
        if current.is_some() && !crate::model::is_antigravity(&model) {
            rows.push(action(
                "Use model default",
                "Clear",
                Intent::Variant(model, None),
            ));
        }
    }
    rows.push(Row::go("models"));
    Content::new(note, rows)
}

fn providers(app: &App) -> Content {
    let mut rows = Vec::new();
    for provider in &app.providers {
        let Some(id) = field(provider, "id") else {
            continue;
        };
        let name = field(provider, "name").unwrap_or(id);
        let count = app
            .models
            .iter()
            .filter(|model| model["providerID"] == id && model["status"] != "deprecated")
            .count();
        if count == 0 {
            rows.push(Row::link(name, "Connect", "connect").describe(format!(
                "{id} · No model is listed. Choose an advertised integration."
            )));
        } else {
            rows.push(
                action(
                    name,
                    format!("{count} models"),
                    Intent::Provider(id.to_owned()),
                )
                .describe(format!(
                    "{id} · Choose a model and profile from the catalog."
                )),
            );
        }
    }
    let note = if !app.online {
        "Offline · provider state not confirmed"
    } else if !app.catalog.ready {
        "Loading the provider catalog…"
    } else if rows.is_empty() {
        "No providers configured here"
    } else {
        "Profiles and available models"
    };
    rows.extend([Row::go("connect"), Row::go("models"), Row::go("quota")]);
    Content::new(note, rows)
}

fn skill_key(skill: &Value) -> Option<String> {
    let id = field(skill, "id")?;
    let location = field(skill, "location").unwrap_or_default();
    Some(format!("{id}:{}", fingerprint(location.as_bytes())))
}

fn selected<'a>(app: &'a App, key: &str) -> Option<&'a Value> {
    let mut found = app
        .skill_catalog
        .iter()
        .filter(|item| skill_key(item).as_deref() == Some(key));
    let skill = found.next()?;
    found.next().is_none().then_some(skill)
}

fn activation(skill: &Value) -> &'static str {
    match skill["autoinvoke"].as_bool() {
        Some(true) => "Automatic",
        Some(false) => "Manual",
        None => "Mode unknown",
    }
}

fn skills(detail: &Detail, app: &App) -> Content {
    use crate::session::DiscoveryState;
    if let Some(key) = &detail.skill {
        let Some(skill) = selected(app, key) else {
            return Content::new("This skill changed or was removed.", [Row::go("skills")]);
        };
        let scope = field(skill, "scope")
            .or_else(|| field(skill, "source"))
            .unwrap_or("Unknown source");
        let mut rows = vec![
            Row::fact("Activation", activation(skill))
                .describe(field(skill, "description").unwrap_or("No description reported")),
            Row::fact("Scope", scope)
                .describe(field(skill, "location").unwrap_or("Source path not reported")),
        ];
        if let Some(content) = field(skill, "content").filter(|content| !content.is_empty()) {
            rows.push(Row::fact("Inspect source", "Read").describe(content));
        }
        if field(skill, "location").is_some_and(|path| !path.is_empty() && !path.contains("://")) {
            rows.push(action("Source file", "Open", Intent::Source(key.clone())));
        }
        for category in ["skills", "instructions"] {
            let entries = skill["conflicts"][category]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !entries.is_empty() {
                rows.push(
                    Row::fact(format!("Conflicting {category}"), entries.len().to_string())
                        .describe(entries.join("\n")),
                );
            }
        }
        rows.extend([
            action("Use in draft", "Insert", Intent::Draft(key.clone()))
                .describe("Add a skill reference without sending the message."),
            Row::go("sessionSkills"),
        ]);
        return Content::new(field(skill, "name").unwrap_or("Selected skill"), rows);
    }
    let mut rows = app
        .skill_catalog
        .iter()
        .filter_map(|item| {
            let name = field(item, "name")?;
            Some(
                action(name, activation(item), Intent::Skill(skill_key(item)?))
                    .describe(field(item, "description").unwrap_or("No description reported")),
            )
        })
        .collect::<Vec<_>>();
    let note = if !app.online {
        "Offline · skill catalog not confirmed"
    } else {
        match &app.discovery.skills {
            DiscoveryState::Failed(reason) => reason,
            DiscoveryState::Reading | DiscoveryState::Refresh | DiscoveryState::Cold => {
                "Loading skills…"
            }
            DiscoveryState::Ready if rows.is_empty() => "No installed skills in this Location",
            DiscoveryState::Ready => "Repository and global tools",
        }
    };
    if app.online
        && !matches!(
            app.discovery.skills,
            DiscoveryState::Reading | DiscoveryState::Refresh
        )
    {
        rows.push(action("Refresh skills", "Read", Intent::RefreshSkills));
    }
    rows.push(Row::go("sessionSkills"));
    Content::new(note, rows)
}

fn remote(app: &App) -> Content {
    let connection = &app.services.remote;
    let status = connection.status();
    let state = field(status, "state");
    let note = if !app.online {
        "Offline · reconnect to check remote access"
    } else if let Some(error) = connection.read_failure() {
        error
    } else if state.is_none() {
        "Reconnect to check the connection status"
    } else {
        "Remote access applies to this runtime"
    };
    let mut rows = vec![
        Row::fact("Connection", state.unwrap_or("Status unknown"))
            .describe(field(status, "message").unwrap_or(note)),
        Row::link("This machine", manage::host(app), "machines"),
    ];
    if app.online
        && connection.read_failure().is_none()
        && let Some(state) = state
    {
        if state == "off" && !status["device"].is_object() {
            rows.push(Row::go("signin"));
        } else {
            rows.push(
                action(
                    if state == "off" {
                        "Enable remote access"
                    } else {
                        "Disable remote access"
                    },
                    "Change",
                    Intent::Remote,
                )
                .describe("Access covers all current and future Sessions on this runtime.")
                .key(fingerprint(status.to_string().as_bytes())),
            );
        }
    }
    rows.push(Row::go("pair"));
    if app.online {
        rows.push(action("Check connection", "Refresh", Intent::RefreshRemote));
    }
    Content::new(note, rows)
}

fn diagnostics(app: &App) -> Content {
    let mut rows = Vec::new();
    if let Some(reason) = &app.session_sync_error {
        rows.push(Row::fact("Session stream", "Interrupted").describe(reason));
    }
    if let Some(reason) = &app.repair_notice {
        rows.push(Row::fact("Local service", "Recovery").describe(reason));
    }
    if let Some(reason) = app.services.remote.read_failure() {
        rows.push(Row::fact("Remote connection", "Failed").describe(reason));
    }
    if let Some(reason) = app.model_switch_problem() {
        rows.push(Row::fact("Model selection", "Failed").describe(reason));
    }
    for item in &app.services.diagnostics {
        rows.push(
            Row::fact(
                field(item, "reason").unwrap_or("Configuration"),
                if item["failClosed"] == true {
                    "Blocked"
                } else {
                    "Notice"
                },
            )
            .describe(
                [field(item, "jsonPath"), field(item, "message")]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        );
    }
    let note = if rows.is_empty() {
        "No recent diagnostics reported"
    } else {
        "Recent runtime diagnostics"
    };
    rows.extend([Row::go("incidents"), Row::go("status"), Row::go("debug")]);
    Content::new(note, rows)
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    match detail.id {
        "cost" => Content::new(
            "Offline · model costs not reported",
            [Row::go("usage"), Row::go("models"), Row::go("status")],
        ),
        "quota" => Content::new(
            "Offline · provider quotas not reported",
            [Row::go("usage"), Row::go("providers"), Row::go("status")],
        ),
        "incident" => Content::new(
            "Choose an incident to inspect its source and recovery.",
            [
                Row::link("Incidents", "Choose", "incidents"),
                Row::go("monitor"),
                Row::go("status"),
            ],
        ),
        "context" => Content::new(
            if !app.online {
                "Offline · context use not reported"
            } else {
                "Loading Session · context not measured"
            },
            [Row::go("memory"), Row::go("recall"), Row::go("status")],
        ),
        "memory" => {
            let recall = &app.recall;
            let label = if !recall.finished {
                "Loading".into()
            } else if recall.incomplete {
                "Partial".into()
            } else {
                format!("{} receipts", recall.entries.len())
            };
            Content::new(
                "Stored and recalled context",
                [
                    Row::link("Recent exchange", "Current", "timeline"),
                    Row::link("Repository memory", label, "recall"),
                    Row::go("summary"),
                    Row::go("sessionSkills"),
                    Row::command("Resident transcript", "Inspect", Command::SessionMemory)
                        .describe("Memory used by the conversation window on this device."),
                ],
            )
        }
        "summary" => {
            let mut rows = vec![Row::link(
                "Current objective",
                actions_goal(app).unwrap_or("No goal reported"),
                "goal",
            )];
            if let Some(record) = app.transcript.compactions.last() {
                rows.push(
                    Row::link(
                        "Context history",
                        field(&record.message, "status").unwrap_or("Status not reported"),
                        "context",
                    )
                    .describe(record.after.as_deref().unwrap_or("Boundary not reported")),
                );
            }
            if let Some(message) = app
                .transcript
                .newest()
                .iter()
                .rev()
                .find(|m| m["type"] == "user")
                && let Some(text) = field(message, "text")
            {
                rows.push(Row::fact("Latest prompt", "Inspect").describe(text));
            }
            rows.extend([
                Row::link("Open evidence", "Files", "artifacts"),
                Row::link("Return to chat", "Current", "focus"),
            ]);
            Content::new("Current Session · recorded context", rows)
        }
        "monitor" => Content::new(
            "Offline · runtime measurements not reported",
            [Row::go("status"), Row::go("system"), Row::go("repair")],
        ),
        "variants" => variants(app),
        "providers" => providers(app),
        "skill" | "skills" => skills(detail, app),
        "sessionSkills" => Content::new(
            "Reconnect to review the instructions loaded for this Session.",
            [Row::go("skills"), Row::go("status")],
        ),
        "thread" => Content::new(
            "Select a Dot thread to review its messages and requests.",
            [
                Row::link("Dot threads", "Choose", "threads"),
                Row::go("dots"),
            ],
        ),
        "machines" => Content::new(
            "Machines and pairing",
            [
                Row::link("This machine", manage::host(app), "status"),
                Row::command("Manage devices", "Read", Command::Machines),
                Row::go("remote"),
                Row::go("pair"),
                Row::go("start"),
            ],
        ),
        "remote" => remote(app),
        "pair" => Content::new(
            "Use a code from the other device.",
            [
                Row::new("Pair a device", "Open", Do::Account(Start::Pairing))
                    .describe("Review the device and pairing instructions before creating a code."),
                Row::link("Enter code", "Manual", "code"),
                Row::command("Local server", "Inspect", Command::Pair),
                Row::go("account"),
            ],
        ),
        "account" => Content::new(
            "This machine and your account",
            [
                Row::new("Manage devices", "Open", Do::Account(Start::Devices)),
                Row::go("signin"),
                Row::link("Join workspace", "Invite", "invite"),
                Row::go("pair"),
                Row::go("remote"),
            ],
        ),
        "signin" => Content::new(
            "Review the requested access before signing in.",
            [
                Row::new("Browser", "Continue", Do::Account(Start::SignIn))
                    .describe("Review the relay, then use Ctrl+O to open it in your browser."),
                Row::link("Device code", "Manual", "code"),
                Row::go("account"),
            ],
        ),
        "invite" => Content::new(
            "Confirm the workspace before joining.",
            [
                Row::new("Invitation link", "Enter", Do::Account(Start::Invitation))
                    .describe("Paste an invitation and review the workspace before accepting."),
                Row::go("account"),
            ],
        ),
        "code" => Content::new(
            "Use the relay and enrollment ID that issued your one-time code.",
            [
                Row::new("One-time code", "Continue", Do::Account(Start::SignIn))
                    .describe("Check the relay and enrollment ID first. The code field is masked."),
                Row::link("Back to sign in", "Cancel", "signin"),
            ],
        ),
        "scrap" => diagnostics(app),
        "update" => {
            let mut rows = vec![
                Row::fact("Installed version", crate::launch::VERSION),
                Row::fact("Release channel", &app.services.info.channel),
            ];
            let note = match &app.updates {
                Updates::Unavailable => "Updates are managed outside this installation.".into(),
                Updates::Idle(_) => {
                    rows.push(Row::command("Check for updates", "Check", Command::Update));
                    "Check this installation for a release.".into()
                }
                Updates::Checking { .. } => "Checking for updates…".into(),
                Updates::Available(version) => {
                    rows.push(Row::command(
                        format!("Review v{version}"),
                        "Install…",
                        Command::Update,
                    ));
                    format!("Update available · v{version}")
                }
                Updates::Installing(_) => "Installing update…".into(),
                Updates::Installed(version) => format!("Reopen YCoding for v{version}"),
            };
            rows.push(Row::go("debug"));
            Content::new(note, rows)
        }
        "repair" => {
            let mut rows = Vec::new();
            if let Some(reason) = &app.repair_notice {
                rows.push(Row::fact("Local launch", "Inspect").describe(reason));
                if app.id.is_some() {
                    rows.push(Row::link("Use repair session", "Open", "focus"));
                }
            }
            if let Some(error) = &app.session_sync_error {
                rows.push(Row::fact("Session stream", "Inspect").describe(error));
            }
            rows.extend([
                Row::link("Review diagnostics", "Read", "debug"),
                Row::link("Choose another host", "Pick", "machines"),
                Row::go("start"),
                Row::go("status"),
            ]);
            Content::new(
                if app.repair_notice.is_some() {
                    "Local service could not start"
                } else if app.online {
                    "Connected · no launch failure reported"
                } else {
                    "Offline · reconnecting to the runtime"
                },
                rows,
            )
        }
        _ => unreachable!(),
    }
}

impl Detail {
    pub(super) fn insight_action(&mut self, app: &mut App, intent: Intent) -> Next {
        use crate::session::DiscoveryState;
        if !self.origin.current(app) {
            self.fail("The Location changed. Open this page again.");
            return Next::Stay;
        }
        match intent {
            Intent::RefreshSkills => {
                if app.online
                    && !matches!(
                        app.discovery.skills,
                        DiscoveryState::Reading | DiscoveryState::Refresh
                    )
                {
                    app.discovery.skills = DiscoveryState::Cold;
                }
            }
            Intent::RefreshRemote => {
                if app.online {
                    return Next::dispatch(Action::Service(app.services.remote.refresh()));
                }
            }
            Intent::Remote => {
                if app.online
                    && app.services.remote.read_failure().is_none()
                    && app.services.remote.status()["state"].is_string()
                {
                    return Next::Use(Do::Command(Command::RemoteToggle));
                }
            }
            Intent::Variant(model, variant) => {
                if !app.online
                    || !app.catalog.ready
                    || app.id.is_some() && (self.origin.verified(app).is_err() || !app.can_write())
                    || route(app).as_ref() != Some(&model)
                    || variant
                        .as_ref()
                        .is_some_and(|name| !cycle::variants(app, &model).contains(name))
                {
                    self.fail("This model changed. Choose a current variant.");
                    return Next::Stay;
                }
                cycle::select(app, &model, Some(variant));
            }
            Intent::Draft(key) => {
                let Some(skill) = selected(app, &key).filter(|_| {
                    matches!(app.discovery.skills, DiscoveryState::Ready) && app.online
                }) else {
                    self.fail("Refresh the skill catalog before inserting this skill.");
                    return Next::Stay;
                };
                let (Some(id), Some(name)) = (field(skill, "id"), field(skill, "name")) else {
                    return Next::Stay;
                };
                let mut draft = app.draft.clone();
                draft.clear_selection();
                let (text, cursor) = draft.visible_cursor();
                if text[..cursor]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
                {
                    draft.insert(" ");
                }
                let before = draft.text();
                draft.complete(
                    draft.visible_cursor().1,
                    &completion::Kind::Skill {
                        id: id.into(),
                        name: name.into(),
                    },
                    false,
                );
                if draft.text() == before {
                    self.fail("The skill reference does not fit in this draft.");
                    return Next::Stay;
                }
                app.draft = draft;
                return Next::Open("editor");
            }
            other => return Next::Use(Do::Insights(other)),
        }
        Next::Stay
    }
}

impl App {
    pub(super) fn insight_intent(&mut self, intent: Intent) -> Action {
        match intent {
            Intent::Skill(key) => {
                if selected(self, &key).is_none() {
                    self.status("Choose a current skill.", true);
                    return Action::None;
                }
                self.remember_page();
                self.detail("skill");
                if let Modal::Tool(page) = &mut self.modal
                    && let Some(detail) = page.detail.as_deref_mut()
                {
                    detail.skill = Some(key);
                }
            }
            Intent::Source(key) => {
                let Some(path) = selected(self, &key)
                    .and_then(|item| field(item, "location"))
                    .filter(|path| self.online && !path.is_empty() && !path.contains("://"))
                    .map(str::to_owned)
                else {
                    self.status("This source is no longer available.", true);
                    return Action::None;
                };
                self.remember_page();
                return files::open_path(self, &path).map_or(Action::None, Action::Files);
            }
            Intent::Provider(id) => {
                if !self.providers.iter().any(|item| item["id"] == id) {
                    self.status("The provider catalog changed.", true);
                    return Action::None;
                }
                self.remember_page();
                let action = self.run(Command::Models);
                if let Modal::Models {
                    selected, filter, ..
                } = &mut self.modal
                {
                    filter.insert(&id);
                    *selected = 0;
                }
                return action;
            }
            _ => unreachable!(),
        }
        Action::None
    }
}
