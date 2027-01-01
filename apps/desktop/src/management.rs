use crate::ui::{
    DisplayRow, DisplayValue, DotsAccess, Intent, IsolatedBrowserControl, ModelSource, Service,
    ServiceAttempt, ServiceChange, SystemChange, SystemView,
};

pub const TITLE: &str = "System and Session tools";
pub const PLUGINS_NOTE: &str = "Plugin discovery is read-only. Configure plugin changes in ycoding.json and restart the backend.";
const PLUGINS_READ_FAILED: &str = "Plugins could not be read. Refresh to retry.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginEntry<'a> {
    pub id: &'a str,
    pub kind: Option<&'a str>,
    pub tools: Option<Vec<&'a str>>,
}

impl<'a> PluginEntry<'a> {
    pub const fn id_only(id: &'a str) -> Self {
        Self {
            id,
            kind: None,
            tools: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PluginInventory<'a> {
    Missing,
    Empty,
    Failed,
    Loaded(Vec<PluginEntry<'a>>),
}

impl<'a> PluginInventory<'a> {
    pub fn from_view(view: Option<&'a SystemView>) -> Self {
        let Some(view) = view else {
            return Self::Missing;
        };
        if view.notices.iter().any(|notice| notice == "Plugins") {
            return Self::Failed;
        }
        match view.sections.get("Plugins") {
            Some(DisplayValue::List(entries)) if entries.is_empty() => Self::Empty,
            Some(DisplayValue::List(entries)) => {
                let items: Vec<_> = entries
                    .iter()
                    .filter_map(|entry| {
                        let id = text(entry, "id").filter(|id| !id.is_empty())?;
                        let kind =
                            text(entry, "kind").filter(|k| matches!(*k, "builtin" | "extension"));
                        let tools = match property(entry, "tools") {
                            Some(DisplayValue::List(list)) => Some(
                                list.iter()
                                    .filter_map(|item| match item {
                                        DisplayValue::Text(name) if !name.is_empty() => {
                                            Some(name.as_str())
                                        }
                                        _ => None,
                                    })
                                    .collect(),
                            ),
                            _ => None,
                        };
                        Some(PluginEntry { id, kind, tools })
                    })
                    .collect();
                if items.is_empty() {
                    Self::Missing
                } else {
                    Self::Loaded(items)
                }
            }
            _ => Self::Missing,
        }
    }

    pub fn message(&self) -> Option<&'static str> {
        match self {
            Self::Missing => Some("The runtime did not send a plugin list."),
            Self::Empty => Some("No entries reported."),
            Self::Failed => Some(PLUGINS_READ_FAILED),
            Self::Loaded(_) => None,
        }
    }
}

pub(crate) const DOTS_COMPUTER_ATTACHMENT: &str = "Computer attachment";
pub(crate) const SERVER_ROUND_TRIP: &str = "Server round trip";
pub const DOTS_NOTE: &str =
    "Dots access and computer attachment are separate from the remote Session relay.";
pub const NO_PAIRING: &str = "No pairing secret has been issued in this dialog.";
pub const READING: &str = "Reading status…";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tab {
    Status,
    AgentsSkills,
    Browser,
    RemotePairing,
    Plugins,
    Dots,
    Providers,
    Mcp,
}

impl Tab {
    pub const ALL: [Self; 8] = [
        Self::Status,
        Self::AgentsSkills,
        Self::Browser,
        Self::RemotePairing,
        Self::Plugins,
        Self::Dots,
        Self::Providers,
        Self::Mcp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Status => "Status & Debug",
            Self::AgentsSkills => "Agents & Skills",
            Self::Browser => "Browser",
            Self::RemotePairing => "Remote & Pairing",
            Self::Plugins => "Plugins",
            Self::Dots => "Dots",
            Self::Providers => "Models & Providers",
            Self::Mcp => "MCP",
        }
    }

    /// The management page this tab belongs to, as the top bar names it.
    pub fn page(self) -> &'static str {
        match self {
            Self::AgentsSkills => "Skills",
            Self::Dots => "Dots",
            Self::Providers => "Providers",
            Self::Mcp => "MCP",
            Self::Status | Self::Browser | Self::RemotePairing | Self::Plugins => "System",
        }
    }

    pub fn for_command(name: &str) -> Option<Self> {
        Some(match name {
            "status" | "debug" => Self::Status,
            "agents" | "skills" => Self::AgentsSkills,
            "browser" => Self::Browser,
            "remote" | "pair" => Self::RemotePairing,
            "plugins" => Self::Plugins,
            "dots" => Self::Dots,
            "connect" => Self::Providers,
            "mcp" | "mcps" => Self::Mcp,
            _ => return None,
        })
    }

    pub fn service(self) -> Option<Service> {
        match self {
            Self::Providers => Some(Service::Providers),
            Self::Mcp => Some(Service::Mcp),
            _ => None,
        }
    }

    pub fn read_intent(self, revision: u64, source: ModelSource) -> Intent {
        if self == Self::RemotePairing {
            Intent::RefreshRemote {
                revision,
                source,
                discard_pairing: false,
            }
        } else if let Some(service) = self.service() {
            Intent::ReadService {
                revision,
                source,
                service,
                refresh: false,
            }
        } else {
            Intent::ReadSystem { revision, source }
        }
    }

    pub fn key(self, key: &str) -> Option<Self> {
        let index = Self::ALL.iter().position(|tab| *tab == self)?;
        let count = Self::ALL.len();
        let next = match key {
            "ArrowRight" => (index + 1) % count,
            "ArrowLeft" => (index + count - 1) % count,
            "Home" => 0,
            "End" => count - 1,
            _ => return None,
        };
        Some(Self::ALL[next])
    }

    fn sections(self) -> &'static [&'static str] {
        match self {
            Self::Status => &["Connection", "Server URLs"],
            Self::AgentsSkills => &["Agents", "Skills", "Session skills"],
            Self::Browser => &[
                "Paired browser",
                "Paired browser tabs",
                "Isolated browser",
                "Isolated browser tabs",
            ],
            Self::RemotePairing => &["Remote"],
            Self::Plugins => &["Plugins"],
            Self::Dots => &["Dots", DOTS_COMPUTER_ATTACHMENT],
            Self::Providers => &["Providers"],
            Self::Mcp => &["MCP servers", "MCP resources", "MCP templates"],
        }
    }

    fn owns(self, section: &str) -> bool {
        let owner = Self::ALL
            .into_iter()
            .find(|tab| tab.sections().contains(&section))
            .unwrap_or(Self::Status);
        owner == self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub label: String,
    pub change: SystemChange,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub notices: Vec<String>,
    pub rows: Vec<DisplayRow>,
    pub note: Option<&'static str>,
    pub controls: Vec<Control>,
}

pub fn body(view: &SystemView, tab: Tab, session: Option<&str>, busy: bool) -> Body {
    body_with_remote(view, tab, session, busy, None)
}

pub fn body_with_remote(
    view: &SystemView,
    tab: Tab,
    session: Option<&str>,
    busy: bool,
    pending: Option<bool>,
) -> Body {
    let mut notices: Vec<_> = view
        .notices
        .iter()
        .filter(|name| tab.owns(name))
        .map(|name| format!("{name} could not be read. Refresh to retry."))
        .collect();
    let mut rows: Vec<DisplayRow> = tab
        .sections()
        .iter()
        .filter_map(|name| {
            view.sections.get(*name).map(|value| {
                let mut details = value.clone();
                if *name == "Isolated browser"
                    && let DisplayValue::Fields(fields) = &mut details
                {
                    fields.remove("tabControlCurrent");
                }
                DisplayRow {
                    title: (*name).into(),
                    details,
                    session_id: None,
                }
            })
        })
        .collect();
    if tab == Tab::Status {
        rows.push(DisplayRow {
            title: "Session".into(),
            details: DisplayValue::Text(session.unwrap_or("No Session").into()),
            session_id: session.map(str::to_owned),
        });
    }
    if tab == Tab::RemotePairing {
        rows.push(DisplayRow {
            title: "Pairing".into(),
            details: view.pairing.as_ref().map_or_else(
                || DisplayValue::Text(NO_PAIRING.into()),
                |pairing| {
                    DisplayValue::Text(format!(
                        "Pairing secret issued · expires {}",
                        pairing.expires_at
                    ))
                },
            ),
            session_id: None,
        });
    }
    let note = match tab {
        Tab::Plugins => Some(PLUGINS_NOTE),
        Tab::Dots => Some(DOTS_NOTE),
        _ => None,
    };
    if tab == Tab::RemotePairing
        && let Some(enabled) = pending
    {
        notices.push(
            if enabled {
                "Enabling remote access…"
            } else {
                "Disabling remote access…"
            }
            .into(),
        );
    }
    Body {
        notices,
        rows,
        note,
        controls: controls(
            view,
            tab,
            session.filter(|_| !busy && pending.is_none()),
            busy,
            pending,
        ),
    }
}

pub fn browser_blocked_reason(
    controls: &[Control],
    has_session: bool,
    busy: bool,
) -> Option<&'static str> {
    if controls.iter().all(|control| control.enabled) {
        None
    } else if !has_session {
        Some("Open a Session first: pairing and isolated browsers belong to a Session.")
    } else if busy {
        Some("Wait for the current change to finish, then try again.")
    } else {
        Some(
            "Pause and Resume need an isolated browser started by this Session. Start one, or refresh if it is already running.",
        )
    }
}

pub fn isolated_browser_allows(view: &SystemView, control: IsolatedBrowserControl) -> bool {
    matches!(view.source, ModelSource::Session(_))
        && view.sections.get("Isolated browser").is_some_and(|status| {
            text(status, "mode") == Some("isolated")
                && text(status, "state") == Some(control.expected_state())
                && property(status, "tabControlCurrent") == Some(&DisplayValue::Flag(true))
        })
}

pub(crate) fn skill_choices(view: &SystemView, selected: Option<&str>) -> Vec<Control> {
    let ModelSource::Session(owner) = &view.source else {
        return Vec::new();
    };
    let mut active = std::collections::BTreeMap::new();
    for row in rows(view.sections.get("Session skills")) {
        if text(row, "state") != Some("active") {
            continue;
        }
        let Some(id) = text(row, "id").filter(|id| !id.trim().is_empty()) else {
            return Vec::new();
        };
        if active.insert(id, row).is_some() {
            return Vec::new();
        }
    }
    let mut matches = std::collections::BTreeSet::new();
    for (id, row) in &active {
        for conflict in rows(property(row, "conflicts")) {
            if text(conflict, "type") == Some("skill")
                && let Some(other) = text(conflict, "id")
                && other != *id
                && active.contains_key(other)
            {
                matches.insert((*id, other));
            }
        }
    }
    matches
        .iter()
        .filter(|&&(winner, loser)| matches.contains(&(loser, winner)))
        .map(|&(winner, loser)| Control {
            label: format!("Keep {winner} over {loser}"),
            change: SystemChange::ResolveSkillConflict {
                winner: winner.to_owned(),
                loser: loser.to_owned(),
            },
            enabled: selected == Some(owner.as_str()),
        })
        .collect()
}

fn controls(
    view: &SystemView,
    tab: Tab,
    session: Option<&str>,
    busy: bool,
    pending: Option<bool>,
) -> Vec<Control> {
    if tab == Tab::AgentsSkills {
        return skill_choices(view, session);
    }
    let owned = matches!(&view.source, ModelSource::Session(id) if session == Some(id.as_str()));
    let session = session.is_some();
    let control = |label: &str, change: SystemChange, enabled: bool| Control {
        label: label.into(),
        change,
        enabled,
    };
    match tab {
        Tab::Browser => vec![
            control("Start pairing", SystemChange::BrowserStart, session),
            control("Forget browser", SystemChange::BrowserForget, session),
            control(
                "Start isolated browser",
                SystemChange::IsolatedBrowserStart { url: String::new() },
                session,
            ),
            control(
                "Stop isolated browser",
                SystemChange::IsolatedBrowserStop,
                session,
            ),
            control(
                "Pause isolated browser",
                SystemChange::IsolatedBrowserControl(IsolatedBrowserControl::Pause),
                owned && isolated_browser_allows(view, IsolatedBrowserControl::Pause),
            ),
            control(
                "Resume isolated browser",
                SystemChange::IsolatedBrowserControl(IsolatedBrowserControl::Resume),
                owned && isolated_browser_allows(view, IsolatedBrowserControl::Resume),
            ),
        ],
        Tab::RemotePairing => {
            let mut controls = vec![control("Pair browser", SystemChange::BrowserStart, session)];
            if let Some(SystemChange::RemoteSet(enabled)) = remote_action(view, pending) {
                let label = if enabled {
                    "Enable remote access"
                } else {
                    "Disable remote access"
                };
                controls.push(control(label, SystemChange::RemoteSet(enabled), !busy));
            }
            controls
        }
        Tab::Dots => dots_access_actions(view)
            .into_iter()
            .map(|access| {
                control(
                    dots_access_label(&access),
                    SystemChange::DotsAccess(access),
                    !busy,
                )
            })
            .chain(view.dots_attachment.as_ref().map(|receipt| {
                control(
                    if receipt.attached {
                        "Detach this computer"
                    } else {
                        "Attach and replace other computers"
                    },
                    SystemChange::DotsComputer(receipt.clone()),
                    !busy,
                )
            }))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn remote_action(view: &SystemView, pending: Option<bool>) -> Option<SystemChange> {
    pending
        .map(|enabled| SystemChange::RemoteSet(!enabled))
        .or_else(|| remote_change(view))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairingCopy {
    Copied,
    Failed,
}

impl PairingCopy {
    pub fn write(secret: &str, write: impl FnOnce(&str) -> bool) -> Self {
        if write(secret) {
            Self::Copied
        } else {
            Self::Failed
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Copied => "Pairing secret copied",
            Self::Failed => "The pairing secret could not be copied.",
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(u64::MAX, |duration| {
            duration.as_millis().try_into().unwrap_or(u64::MAX)
        })
}

pub fn dots_status_rows(view: &SystemView) -> Vec<(&'static str, String)> {
    let dots = view.sections.get("Dots");
    let access = dots.and_then(|status| property(status, "access"));
    let config = dots.and_then(|status| property(status, "configuration"));
    let connection = dots.and_then(|status| property(status, "connection"));
    let computer = view.sections.get(DOTS_COMPUTER_ATTACHMENT);
    let flag = |item: Option<&DisplayValue>, key, yes: &'static str, no: &'static str| match item
        .and_then(|item| property(item, key))
    {
        Some(DisplayValue::Flag(true)) => yes,
        Some(DisplayValue::Flag(false)) => no,
        _ => "Not provided by the runtime",
    };
    let state = |item: Option<&DisplayValue>, key| {
        item.and_then(|item| text(item, key)).map_or_else(
            || "Not provided by the runtime".to_owned(),
            |state| {
                let mut chars = state.chars();
                chars
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase)
                    .chain(chars)
                    .collect()
            },
        )
    };
    let mut rows = vec![
        (
            "Access",
            flag(access, "enabled", "Enabled", "Disabled").to_owned(),
        ),
        (
            "Configuration",
            flag(config, "ready", "Ready", "Not ready").to_owned(),
        ),
        ("Dots connection", state(connection, "state")),
        ("Computer attachment", state(computer, "state")),
        ("Computer readiness", state(computer, "readiness")),
        (
            "Task availability",
            flag(
                computer,
                "usableForTasks",
                "Can run tasks",
                "Cannot run tasks",
            )
            .to_owned(),
        ),
    ];
    for (label, item, key) in [
        ("ChatGPT profile", config, "profile"),
        ("Configuration detail", config, "message"),
        ("Connection detail", connection, "message"),
        ("Computer", computer, "name"),
        ("Attachment detail", computer, "message"),
    ] {
        if let Some(value) = item
            .and_then(|item| text(item, key))
            .filter(|value| !value.is_empty())
        {
            rows.push((label, value.to_owned()));
        }
    }
    if let Some(DisplayValue::Number(revision)) =
        access.and_then(|status| property(status, "revision"))
    {
        rows.push(("Access revision", revision.to_string()));
    }
    rows
}

pub(crate) fn dots_computer_allows(view: &SystemView, change: &SystemChange) -> bool {
    matches!(change, SystemChange::DotsComputer(receipt) if view.dots_attachment.as_ref() == Some(receipt))
}

pub(crate) fn dots_access_label(access: &DotsAccess) -> &'static str {
    match access {
        DotsAccess::Allow {
            already_enabled: false,
            ..
        } => "Allow access",
        DotsAccess::Allow {
            already_enabled: true,
            ..
        } => "Finish access",
        DotsAccess::Revoke { .. } => "Revoke access",
    }
}

pub(crate) fn dots_access_actions(view: &SystemView) -> Vec<DotsAccess> {
    let Some(status) = view.sections.get("Dots") else {
        return Vec::new();
    };
    let Some(access) = property(status, "access") else {
        return Vec::new();
    };
    let (Some(DisplayValue::Flag(enabled)), Some(DisplayValue::Number(revision))) =
        (property(access, "enabled"), property(access, "revision"))
    else {
        return Vec::new();
    };
    if !(0.0..=9_007_199_254_740_991.0).contains(revision) || revision.fract() != 0.0 {
        return Vec::new();
    }
    let expected_revision = *revision as u64;
    let attached = view
        .sections
        .get(DOTS_COMPUTER_ATTACHMENT)
        .and_then(|computer| text(computer, "state"))
        == Some("attached");
    let mut actions = Vec::new();
    if (!*enabled || !attached)
        && let Some(config) = property(status, "configuration")
        && property(config, "ready") == Some(&DisplayValue::Flag(true))
        && let Some(profile) = text(config, "profile").filter(|profile| !profile.trim().is_empty())
        && let Some(binding) = &view.dots_consent_binding
    {
        actions.push(DotsAccess::Allow {
            already_enabled: *enabled,
            expected_revision,
            expected_profile: profile.to_owned(),
            expected_binding: binding.clone(),
        });
    }
    if *enabled {
        actions.push(DotsAccess::Revoke { expected_revision });
    }
    actions
}

pub fn remote_change(view: &SystemView) -> Option<SystemChange> {
    let Some(DisplayValue::Fields(fields)) = view.sections.get("Remote") else {
        return None;
    };
    match fields.get("state") {
        Some(DisplayValue::Text(state)) if state == "off" => Some(SystemChange::RemoteSet(true)),
        Some(DisplayValue::Text(state))
            if matches!(state.as_str(), "connecting" | "on" | "error") =>
        {
            Some(SystemChange::RemoteSet(false))
        }
        _ => None,
    }
}

pub fn rows(value: Option<&DisplayValue>) -> &[DisplayValue] {
    match value {
        Some(DisplayValue::List(rows)) => rows,
        _ => &[],
    }
}

pub fn property<'a>(value: &'a DisplayValue, key: &str) -> Option<&'a DisplayValue> {
    match value {
        DisplayValue::Fields(fields) => fields.get(key),
        _ => None,
    }
}

pub fn text<'a>(value: &'a DisplayValue, key: &str) -> Option<&'a str> {
    match property(value, key) {
        Some(DisplayValue::Text(text)) => Some(text),
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum CredentialDefault {
    Default,
    NotDefault,
    Unreported,
}

#[cfg(any(target_os = "macos", test))]
impl CredentialDefault {
    pub(crate) fn from_row(credential: &DisplayValue) -> Self {
        match property(credential, "active") {
            Some(DisplayValue::Flag(true)) => Self::Default,
            Some(DisplayValue::Flag(false)) => Self::NotDefault,
            _ => Self::Unreported,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::NotDefault => "Not default",
            Self::Unreported => "Default status not reported",
        }
    }

    pub(crate) fn can_set_default(self) -> bool {
        self != Self::Default
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) const CUSTOM_PROVIDER_LABEL: &str = "Custom OpenAI-compatible Endpoint";

#[cfg(any(target_os = "macos", test))]
pub(crate) struct ProviderEntry<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub value: &'a DisplayValue,
}

#[cfg(any(target_os = "macos", test))]
const BUILTIN_PROVIDER_NAMES: &[(&str, &str)] = &[
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("openrouter", "OpenRouter"),
    ("google", "Google"),
    ("grok", "Grok"),
];

#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_builtin_provider(id: &str) -> bool {
    BUILTIN_PROVIDER_NAMES.iter().any(|&(known, _)| known == id)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn provider_display_name<'a>(id: &'a str, view: Option<&'a SystemView>) -> &'a str {
    if id == "antigravity" {
        return "Antigravity";
    }
    BUILTIN_PROVIDER_NAMES
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, label)| *label)
        .or_else(|| {
            rows(view?.sections.get("Providers"))
                .iter()
                .find(|entry| text(entry, "id") == Some(id))
                .and_then(|entry| text(entry, "name"))
        })
        .unwrap_or(id)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn provider_registry(
    view: &SystemView,
) -> (Vec<ProviderEntry<'_>>, Vec<ProviderEntry<'_>>) {
    let built_ins = BUILTIN_PROVIDER_NAMES;
    let offered = rows(view.sections.get("Providers"));
    let built_in = built_ins
        .iter()
        .filter_map(|&(id, name)| {
            let value = offered.iter().find(|entry| text(entry, "id") == Some(id))?;
            Some(ProviderEntry { id, name, value })
        })
        .collect();
    let custom = offered
        .iter()
        .filter_map(|value| {
            let id = text(value, "id")?;
            if ycoding_schema::provider::is_retired(id) || is_builtin_provider(id) {
                return None;
            }
            Some(ProviderEntry {
                id,
                name: text(value, "name").unwrap_or(id),
                value,
            })
        })
        .collect();
    (built_in, custom)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn provider_matches(name: &str, id: &str, lowercase_query: &str) -> bool {
    let alias = if id == "anthropic" { "Claude " } else { "" };
    format!("{alias}{name} {id}")
        .to_lowercase()
        .contains(lowercase_query)
}

pub fn service_allows(
    view: &SystemView,
    attempt: Option<&ServiceAttempt>,
    change: &ServiceChange,
) -> bool {
    use crate::ui::{AttemptAction, CredentialAction};
    let listed = |name: &str| rows(view.sections.get(name));
    let providers = listed("Providers");
    let methods = |owner: &str| {
        providers
            .iter()
            .find(|provider| text(provider, "id") == Some(owner))
            .map_or(&[][..], |provider| rows(property(provider, "methods")))
    };
    let check_text =
        |text: &str| !text.trim().is_empty() && text.len() <= 65_536 && !text.contains('\0');
    match change {
        ServiceChange::Key {
            integration, key, ..
        } => {
            attempt.is_none()
                && check_text(key)
                && methods(integration)
                    .iter()
                    .any(|method| text(method, "type") == Some("key"))
        }
        ServiceChange::Authorize {
            integration,
            method,
            oauth,
            ..
        } => {
            attempt.is_none()
                && methods(integration).iter().any(|entry| {
                    text(entry, "id") == Some(method.as_str())
                        && text(entry, "type") == Some(if *oauth { "oauth" } else { "command" })
                })
        }
        ServiceChange::Attempt { id, action, .. } => {
            view.sections.contains_key("Providers")
                && attempt.is_some_and(|attempt| {
                    attempt.id == *id && (*action != AttemptAction::Complete || attempt.oauth)
                })
        }
        ServiceChange::DismissAttempt(id) => {
            view.sections.contains_key("Providers")
                && attempt.is_some_and(|attempt| {
                    attempt.id == *id
                        && matches!(text(&attempt.details, "status"), Some("expired" | "failed"))
                })
        }
        ServiceChange::WellKnown(url) => {
            attempt.is_none() && view.sections.contains_key("Providers") && check_text(url)
        }
        ServiceChange::Credential { id, action, label } => {
            attempt.is_none()
                && (action != &CredentialAction::Rename || label.as_deref().is_some_and(check_text))
                && providers
                    .iter()
                    .flat_map(|provider| rows(property(provider, "connections")))
                    .any(|credential| {
                        text(credential, "type") == Some("credential")
                            && text(credential, "id") == Some(id)
                            && (*action != CredentialAction::Refresh
                                || text(credential, "kind") == Some("oauth"))
                    })
        }
        ServiceChange::Mcp { name, .. } => listed("MCP servers")
            .iter()
            .any(|server| text(server, "name") == Some(name)),
        ServiceChange::McpAdd { name, .. } => {
            view.sections.contains_key("MCP servers")
                && check_text(name)
                && !listed("MCP servers")
                    .iter()
                    .any(|server| text(server, "name") == Some(name))
        }
    }
}

pub fn prompt(change: &SystemChange) -> String {
    match change {
        SystemChange::RemoteSet(true) => {
            "Enable remote access? Connecting grants the machine owner access to every existing and future Session on this backend.".into()
        }
        SystemChange::DotsAccess(DotsAccess::Allow { expected_profile, .. }) => format!(
            "Let Dots use this computer with ChatGPT profile {}? Dot threads can read and write local files and run commands with host-user access, without per-operation YCoding approvals. Direct YCoding Session tools keep their own target policy. This grant covers existing and future eligible Sessions on this backend. You are responsible for these actions. Other computers stay connected.",
            crate::view::safe_text(expected_profile),
        ),
        SystemChange::DotsAccess(DotsAccess::Revoke { .. }) => {
            "Revoking this grant stops new Dots access on this backend. Work already admitted can continue.".into()
        }
        SystemChange::DotsComputer(receipt) => {
            if receipt.attached {
                "Detach this computer from Dots?".into()
            } else {
                "Attach this computer to Dots and replace other computer attachments?".into()
            }
        }
        SystemChange::RemoteSet(false) => "Disable remote access?".into(),
        SystemChange::ResolveSkillConflict { winner, loser } => format!("Keep {winner} and deactivate {loser} in this Session?"),
        SystemChange::BrowserStart => "Start browser pairing for this Session?".into(),
        SystemChange::BrowserForget => "Forget the paired browser for this Session?".into(),
        SystemChange::IsolatedBrowserStart { .. } => {
            "Start an isolated browser for this Session?".into()
        }
        SystemChange::IsolatedBrowserStop => "Stop the isolated browser for this Session?".into(),
        SystemChange::IsolatedBrowserControl(IsolatedBrowserControl::Pause) => {
            "Pause the isolated browser for this Session?".into()
        }
        SystemChange::IsolatedBrowserControl(IsolatedBrowserControl::Resume) => {
            "Resume the isolated browser for this Session?".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ModelSource, Pairing};
    use std::collections::BTreeMap;

    fn view() -> SystemView {
        let mut sections = BTreeMap::new();
        sections.insert("Connection".into(), DisplayValue::Text("ready".into()));
        sections.insert(
            "Remote".into(),
            DisplayValue::Fields(BTreeMap::from([(
                "state".into(),
                DisplayValue::Text("off".into()),
            )])),
        );
        sections.insert("Plugins".into(), DisplayValue::List(Vec::new()));
        SystemView {
            source: ModelSource::Directory(None),
            sections,
            notices: vec!["Skills".into(), "Dots".into(), "Server URLs".into()],
            pairing: None,
            dots_attachment: None,
            dots_consent_binding: None,
        }
    }

    #[test]
    fn skill_choices_compare_only_active_conflicts_in_the_selected_session() {
        let mut system = view();
        system.source = ModelSource::Session("ses_a".into());
        let skill = |id: &str, other: &str, state: &str| {
            DisplayValue::Fields(BTreeMap::from([
                ("id".into(), DisplayValue::Text(id.into())),
                ("name".into(), DisplayValue::Text("Release".into())),
                ("state".into(), DisplayValue::Text(state.into())),
                (
                    "conflicts".into(),
                    DisplayValue::List(vec![DisplayValue::Fields(BTreeMap::from([
                        ("type".into(), DisplayValue::Text("skill".into())),
                        ("id".into(), DisplayValue::Text(other.into())),
                    ]))]),
                ),
            ]))
        };
        system.sections.insert(
            "Session skills".into(),
            DisplayValue::List(vec![
                skill("project:release", "global:release", "active"),
                skill("global:release", "project:release", "active"),
                skill("stale", "global:release", "inactive"),
            ]),
        );
        let choices = body(&system, Tab::AgentsSkills, Some("ses_a"), false).controls;
        assert_eq!(choices.len(), 2);
        assert!(choices.iter().all(|c| c.enabled));
        assert_ne!(choices[0].label, choices[1].label);
        assert!(
            choices
                .iter()
                .all(|c| prompt(&c.change).contains("project:release")
                    && prompt(&c.change).contains("global:release"))
        );
        assert!(
            !body(&system, Tab::AgentsSkills, Some("ses_b"), false)
                .controls
                .iter()
                .any(|c| c.enabled)
        );
        assert!(
            !body(&system, Tab::AgentsSkills, Some("ses_a"), true)
                .controls
                .iter()
                .any(|c| c.enabled)
        );
    }

    #[test]
    fn every_tab_names_the_management_page_the_top_bar_shows() {
        let pages = Tab::ALL.map(Tab::page);
        assert_eq!(
            pages,
            [
                "System",
                "Skills",
                "System",
                "System",
                "System",
                "Dots",
                "Providers",
                "MCP"
            ]
        );
    }

    #[test]
    fn provider_default_status_matches_reported_bun_states() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/provider-profile-status.json"
        ))
        .unwrap();
        for case in cases {
            let fields = case["credential"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| {
                    let value = match value {
                        serde_json::Value::Bool(value) => DisplayValue::Flag(*value),
                        serde_json::Value::String(value) => DisplayValue::Text(value.clone()),
                        _ => DisplayValue::Empty,
                    };
                    (key.clone(), value)
                })
                .collect();
            let status = CredentialDefault::from_row(&DisplayValue::Fields(fields));
            assert_eq!(status.label(), case["label"].as_str().unwrap());
            assert_eq!(
                status.can_set_default(),
                case["canSetDefault"].as_bool().unwrap()
            );
        }
    }

    #[test]
    fn provider_registry_uses_bun_discovery_order_and_search_identity() {
        let provider = |id: &str, name: &str| {
            DisplayValue::Fields(BTreeMap::from([
                ("id".into(), DisplayValue::Text(id.into())),
                ("name".into(), DisplayValue::Text(name.into())),
            ]))
        };
        let mut view = view();
        view.sections.insert(
            "Providers".into(),
            DisplayValue::List(vec![
                provider("openrouter", "Remote OpenRouter"),
                provider("google", "Google"),
                provider("custom-east", "East"),
                provider("anthropic", "Anthropic"),
                provider("grok", "Remote Grok"),
                provider("muse", "Retired"),
                provider("cursor", "Retired Cursor"),
                provider("openai", "Remote OpenAI"),
                provider("custom-west", "West"),
            ]),
        );
        let (built_in, custom) = provider_registry(&view);
        assert_eq!(provider_display_name("antigravity", None), "Antigravity");
        assert_eq!(
            built_in
                .iter()
                .map(|row| (row.id, row.name))
                .collect::<Vec<_>>(),
            [
                ("openai", "OpenAI"),
                ("anthropic", "Anthropic"),
                ("openrouter", "OpenRouter"),
                ("google", "Google"),
                ("grok", "Grok"),
            ],
        );
        assert_eq!(
            custom
                .iter()
                .map(|row| (row.id, row.name))
                .collect::<Vec<_>>(),
            [("custom-east", "East"), ("custom-west", "West")],
        );
        assert_eq!(text(built_in[1].value, "name"), Some("Anthropic"));
        assert!(provider_matches(
            built_in[1].name,
            built_in[1].id,
            "claude anthropic"
        ));
        assert!(provider_matches(
            custom[1].name,
            custom[1].id,
            "custom-west"
        ));
        assert!(provider_matches(
            CUSTOM_PROVIDER_LABEL,
            "custom-openai-endpoint",
            "compatible"
        ));
        assert!(!provider_matches(
            custom[1].name,
            custom[1].id,
            "custom east"
        ));
    }

    #[test]
    fn commands_open_their_tab_and_keys_wrap() {
        assert_eq!(Tab::for_command("debug"), Some(Tab::Status));
        assert_eq!(Tab::for_command("skills"), Some(Tab::AgentsSkills));
        assert_eq!(Tab::for_command("pair"), Some(Tab::RemotePairing));
        assert_eq!(Tab::for_command("plugins"), Some(Tab::Plugins));
        assert_eq!(Tab::for_command("browser"), Some(Tab::Browser));
        assert_eq!(Tab::for_command("connect"), Some(Tab::Providers));
        assert_eq!(Tab::for_command("mcp"), Some(Tab::Mcp));
        assert_eq!(Tab::Status.key("ArrowLeft"), Some(Tab::Mcp));
        assert_eq!(Tab::Mcp.key("ArrowRight"), Some(Tab::Status));
        assert_eq!(Tab::Browser.key("Home"), Some(Tab::Status));
        assert_eq!(Tab::Browser.key("End"), Some(Tab::Mcp));
        assert_eq!(Tab::Browser.key("Enter"), None);
        assert_eq!(
            Tab::ALL.map(Tab::label),
            [
                "Status & Debug",
                "Agents & Skills",
                "Browser",
                "Remote & Pairing",
                "Plugins",
                "Dots",
                "Models & Providers",
                "MCP"
            ]
        );
    }

    #[test]
    fn plugin_inventory_keeps_order_and_distinguishes_empty_missing_and_failed() {
        let mut state = view();
        assert_eq!(
            PluginInventory::from_view(None).message(),
            Some("The runtime did not send a plugin list.")
        );
        assert_eq!(
            PluginInventory::from_view(Some(&state)).message(),
            Some("No entries reported.")
        );
        state.sections.remove("Plugins");
        assert_eq!(
            PluginInventory::from_view(Some(&state)),
            PluginInventory::Missing
        );

        let plugin = |id: &str, kind: Option<&str>, tools: Option<Vec<&str>>| {
            let mut fields = BTreeMap::from([
                ("id".into(), DisplayValue::Text(id.into())),
                ("private".into(), DisplayValue::Text("not displayed".into())),
            ]);
            if let Some(kind) = kind {
                fields.insert("kind".into(), DisplayValue::Text(kind.into()));
            }
            if let Some(tools) = tools {
                fields.insert(
                    "tools".into(),
                    DisplayValue::List(
                        tools
                            .into_iter()
                            .map(|name| DisplayValue::Text(name.into()))
                            .collect(),
                    ),
                );
            }
            DisplayValue::Fields(fields)
        };
        state.sections.insert(
            "Plugins".into(),
            DisplayValue::List(vec![
                plugin("z", Some("builtin"), Some(vec!["read_file", "grep"])),
                plugin("a", Some("extension"), Some(vec!["docs.search"])),
            ]),
        );
        assert_eq!(
            PluginInventory::from_view(Some(&state)),
            PluginInventory::Loaded(vec![
                PluginEntry {
                    id: "z",
                    kind: Some("builtin"),
                    tools: Some(vec!["read_file", "grep"]),
                },
                PluginEntry {
                    id: "a",
                    kind: Some("extension"),
                    tools: Some(vec!["docs.search"]),
                },
            ])
        );
        state.notices.push("Plugins".into());
        assert_eq!(
            PluginInventory::from_view(Some(&state)).message(),
            Some(PLUGINS_READ_FAILED)
        );
        assert!(body(&state, Tab::Plugins, None, false).controls.is_empty());
        let source = ModelSource::Directory(Some("/fixture/worktree".into()));
        assert!(matches!(
            Tab::Plugins.read_intent(7, source.clone()),
            Intent::ReadSystem { revision: 7, source: target } if target == source
        ));
    }

    #[test]
    fn notices_and_sections_stay_on_their_tab() {
        let view = view();
        let status = body(&view, Tab::Status, None, false);
        assert_eq!(
            status.notices,
            vec!["Server URLs could not be read. Refresh to retry."]
        );
        assert_eq!(
            status
                .rows
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Connection", "Session"]
        );
        assert_eq!(
            status.rows[1].details,
            DisplayValue::Text("No Session".into())
        );
        let plugins = body(&view, Tab::Plugins, None, false);
        assert_eq!(plugins.note, Some(PLUGINS_NOTE));
        assert!(plugins.notices.is_empty());
        let dots = body(&view, Tab::Dots, None, false);
        assert_eq!(
            dots.notices,
            vec!["Dots could not be read. Refresh to retry."]
        );
        assert_eq!(
            body(&view, Tab::AgentsSkills, None, false).notices,
            vec!["Skills could not be read. Refresh to retry."]
        );
    }

    #[test]
    fn isolated_browser_controls_require_the_matching_owned_state() {
        let mut view = view();
        view.source = ModelSource::Session("ses_a".into());
        for (state, current, expected) in [
            ("ready", true, Some(IsolatedBrowserControl::Pause)),
            ("paused", true, Some(IsolatedBrowserControl::Resume)),
            ("ready", false, None),
            ("paused", false, None),
            ("stopped", true, None),
        ] {
            view.sections.insert(
                "Isolated browser".into(),
                DisplayValue::Fields(BTreeMap::from([
                    ("mode".into(), DisplayValue::Text("isolated".into())),
                    ("state".into(), DisplayValue::Text(state.into())),
                    ("tabControlCurrent".into(), DisplayValue::Flag(current)),
                ])),
            );
            for (session, busy, expected) in [
                (Some("ses_a"), false, expected),
                (Some("ses_b"), false, None),
                (None, false, None),
                (Some("ses_a"), true, None),
            ] {
                let offered = body(&view, Tab::Browser, session, busy)
                    .controls
                    .into_iter()
                    .filter_map(|option| match option.change {
                        SystemChange::IsolatedBrowserControl(control) if option.enabled => {
                            Some(control)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(offered, expected.into_iter().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn browser_controls_need_a_session_and_remote_toggles_its_state() {
        let mut view = view();
        let browser = body(&view, Tab::Browser, None, false);
        assert!(browser.controls.iter().all(|control| !control.enabled));
        let browser = body(&view, Tab::Browser, Some("ses_a"), false);
        assert_eq!(
            browser
                .controls
                .iter()
                .filter(|control| control.enabled)
                .count(),
            4
        );
        let remote = body(&view, Tab::RemotePairing, None, false);
        assert_eq!(
            remote
                .controls
                .iter()
                .map(|control| (control.label.as_str(), control.enabled))
                .collect::<Vec<_>>(),
            vec![("Pair browser", false), ("Enable remote access", true)]
        );
        assert_eq!(remote.controls[1].change, SystemChange::RemoteSet(true));
        assert_eq!(
            remote.rows.last().unwrap().details,
            DisplayValue::Text(NO_PAIRING.into())
        );
        assert_eq!(
            prompt(&remote.controls[1].change),
            "Enable remote access? Connecting grants the machine owner access to every existing and future Session on this backend."
        );
        assert_eq!(
            prompt(&SystemChange::RemoteSet(false)),
            "Disable remote access?"
        );
        if let Some(DisplayValue::Fields(fields)) = view.sections.get_mut("Remote") {
            fields.insert("state".into(), DisplayValue::Text("connecting".into()));
        }
        let active = body(&view, Tab::RemotePairing, None, false);
        assert_eq!(active.controls[1].change, SystemChange::RemoteSet(false));
        view.sections.remove("Remote");
        assert_eq!(
            body(&view, Tab::RemotePairing, None, false).controls.len(),
            1
        );
        view.pairing = Some(Pairing {
            secret: "secret".into(),
            expires_at: 9,
        });
        let remote = body(&view, Tab::RemotePairing, Some("ses_a"), true);
        assert!(remote.controls.iter().all(|control| !control.enabled));
        assert_eq!(
            remote.rows.last().unwrap().details,
            DisplayValue::Text("Pairing secret issued · expires 9".into())
        );
    }

    #[test]
    fn remote_offer_reverses_pending_preference_without_waiting_for_reported_state() {
        let view = view();
        let pending = body_with_remote(&view, Tab::RemotePairing, Some("ses_a"), false, Some(true));
        assert_eq!(pending.notices, ["Enabling remote access…"]);
        assert_eq!(pending.controls[1].change, SystemChange::RemoteSet(false));
        assert!(pending.controls[1].enabled);
        assert!(!pending.controls[0].enabled);
        let pending = body_with_remote(&view, Tab::RemotePairing, None, false, Some(false));
        assert_eq!(pending.notices, ["Disabling remote access…"]);
        assert_eq!(pending.controls[1].change, SystemChange::RemoteSet(true));
    }

    #[test]
    fn settings_services_use_their_own_location_read_and_display_scope() {
        let source = ModelSource::Directory(Some("/synthetic".into()));
        for (tab, service) in [
            (Tab::Providers, Service::Providers),
            (Tab::Mcp, Service::Mcp),
        ] {
            assert_eq!(
                tab.read_intent(7, source.clone()),
                Intent::ReadService {
                    revision: 7,
                    source: source.clone(),
                    service,
                    refresh: false,
                }
            );
        }
        let mut snapshot = view();
        snapshot.sections.insert(
            "Providers".into(),
            DisplayValue::Text("One provider".into()),
        );
        snapshot.sections.insert(
            "MCP servers".into(),
            DisplayValue::Text("One MCP server".into()),
        );
        let provider = body(&snapshot, Tab::Providers, None, false);
        let mcp = body(&snapshot, Tab::Mcp, None, false);
        assert_eq!(provider.rows.len(), 1);
        assert_eq!(provider.rows[0].title, "Providers");
        assert_eq!(mcp.rows.len(), 1);
        assert_eq!(mcp.rows[0].title, "MCP servers");
    }

    #[test]
    fn dots_presentation_labels_reported_states_without_receipt_fields() {
        let mut view = view();
        let fields = |pairs: &[(&str, DisplayValue)]| {
            DisplayValue::Fields(
                pairs
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone()))
                    .collect(),
            )
        };
        view.sections.insert(
            "Dots".into(),
            fields(&[
                ("access", fields(&[("enabled", DisplayValue::Flag(false))])),
                (
                    "configuration",
                    fields(&[("ready", DisplayValue::Flag(true))]),
                ),
                (
                    "connection",
                    fields(&[
                        ("state", DisplayValue::Text("unavailable".into())),
                        ("message", DisplayValue::Text("No Dots connection".into())),
                    ]),
                ),
            ]),
        );
        view.sections.insert(
            DOTS_COMPUTER_ATTACHMENT.into(),
            fields(&[
                ("state", DisplayValue::Text("attached".into())),
                ("usableForTasks", DisplayValue::Flag(false)),
                ("name", DisplayValue::Text("Fixture desk".into())),
                (
                    "message",
                    DisplayValue::Text("Waiting for a connection".into()),
                ),
                ("target", DisplayValue::Text("do-not-display".into())),
            ]),
        );
        assert_eq!(
            dots_status_rows(&view),
            [
                ("Access", "Disabled"),
                ("Configuration", "Ready"),
                ("Dots connection", "Unavailable"),
                ("Computer attachment", "Attached"),
                ("Computer readiness", "Not provided by the runtime"),
                ("Task availability", "Cannot run tasks"),
                ("Connection detail", "No Dots connection"),
                ("Computer", "Fixture desk"),
                ("Attachment detail", "Waiting for a connection"),
            ]
            .map(|(label, value)| (label, value.to_owned()))
        );
    }

    #[test]
    fn dots_on_offers_scoped_finish_only_when_attachment_is_unconfirmed() {
        let mut snapshot = view();
        snapshot.dots_consent_binding =
            Some(crate::ui::DotsConsentBinding("fixture-binding".into()));
        snapshot.sections.insert(
            "Dots".into(),
            crate::pending::display(serde_json::json!({
                "access":{"enabled":true,"revision":18},
                "configuration":{"ready":true,"profile":"fixture-profile"},
                "connection":{"state":"error"}
            })),
        );
        let labels = |snapshot: &SystemView| {
            body(snapshot, Tab::Dots, None, false)
                .controls
                .into_iter()
                .map(|control| control.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&snapshot), ["Finish access", "Revoke access"]);
        snapshot.sections.insert(
            DOTS_COMPUTER_ATTACHMENT.into(),
            crate::pending::display(serde_json::json!({"state":"detached","usableForTasks":false})),
        );
        snapshot.dots_attachment = Some(crate::ui::DotsAttachment {
            attached: false,
            access_revision: 18,
            target: None,
        });
        assert_eq!(
            labels(&snapshot),
            [
                "Finish access",
                "Revoke access",
                "Attach and replace other computers"
            ]
        );
        let consent = prompt(&body(&snapshot, Tab::Dots, None, false).controls[0].change);
        assert!(consent.contains("fixture-profile"));
        assert!(consent.contains("Other computers stay connected"));
        snapshot.sections.insert(
            DOTS_COMPUTER_ATTACHMENT.into(),
            crate::pending::display(serde_json::json!({"state":"attached"})),
        );
        snapshot.dots_attachment.as_mut().unwrap().attached = true;
        assert_eq!(labels(&snapshot), ["Revoke access", "Detach this computer"]);
    }

    #[test]
    fn dots_access_without_consent_binding_disables_allow_but_keeps_revocation() {
        let mut snapshot = view();
        for enabled in [false, true] {
            snapshot.sections.insert(
                "Dots".into(),
                crate::pending::display(serde_json::json!({
                    "access":{"enabled":enabled,"revision":17},
                    "configuration":{"ready":true,"profile":"fixture-profile"},
                    "connection":{"state":"off"}
                })),
            );
            let controls = body(&snapshot, Tab::Dots, None, false).controls;
            assert_eq!(
                controls
                    .into_iter()
                    .map(|control| control.label)
                    .collect::<Vec<_>>(),
                if enabled {
                    vec!["Revoke access"]
                } else {
                    Vec::new()
                }
            );
        }
    }

    #[test]
    fn dots_consent_view_requires_a_ready_profile_and_distinguishes_access_from_attachment() {
        let mut snapshot = view();
        snapshot.dots_consent_binding = Some(crate::ui::DotsConsentBinding(
            "synthetic-consent-binding".into(),
        ));
        let status = |enabled, ready, profile: Option<&str>| {
            crate::pending::display(serde_json::json!({
                "access":{"enabled":enabled,"revision":17},
                "configuration":{"ready":ready,"profile":profile},
                "connection":{"state":"unavailable"}
            }))
        };
        snapshot
            .sections
            .insert("Dots".into(), status(false, true, Some("fixture-profile")));
        let visible = body(&snapshot, Tab::Dots, None, false);
        let labels = visible
            .controls
            .iter()
            .map(|control| control.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["Allow access"]);
        let allow = &visible.controls[0];
        assert!(allow.enabled);
        let mut replaced = snapshot.clone();
        replaced.dots_consent_binding = Some(crate::ui::DotsConsentBinding(
            "replaced-consent-binding".into(),
        ));
        let SystemChange::DotsAccess(allowed) = &allow.change else {
            panic!("expected scoped access");
        };
        assert!(!dots_access_actions(&replaced).contains(allowed));
        let consent = prompt(&allow.change);
        for text in [
            "fixture-profile",
            "read and write local files",
            "run commands with host-user access",
            "without per-operation YCoding approvals",
            "Direct YCoding Session tools keep their own target policy",
            "existing and future eligible Sessions",
            "You are responsible for these actions",
            "Other computers",
        ] {
            assert!(consent.contains(text), "missing {text}: {consent}");
        }
        assert!(!body(&snapshot, Tab::Dots, None, true).controls[0].enabled);
        assert!(
            dots_status_rows(&snapshot)
                .iter()
                .any(|(label, value)| *label == "ChatGPT profile" && value == "fixture-profile")
        );

        for (ready, profile) in [
            (true, None),
            (true, Some(" ")),
            (false, Some("fixture-profile")),
        ] {
            snapshot
                .sections
                .insert("Dots".into(), status(false, ready, profile));
            assert!(body(&snapshot, Tab::Dots, None, false).controls.is_empty());
        }

        snapshot
            .sections
            .insert("Dots".into(), status(true, false, None));
        snapshot.sections.insert(
            DOTS_COMPUTER_ATTACHMENT.into(),
            crate::pending::display(serde_json::json!({
                "state":"detached", "usableForTasks":false
            })),
        );
        let on = body(&snapshot, Tab::Dots, None, false);
        assert_eq!(on.controls[0].label, "Revoke access");
        let revoke = prompt(&on.controls[0].change);
        assert!(revoke.contains("stops new Dots access"));
        assert!(revoke.contains("already admitted"));
        let rows = dots_status_rows(&snapshot);
        for (label, value) in [
            ("Access", "Enabled"),
            ("Computer attachment", "Detached"),
            ("Task availability", "Cannot run tasks"),
        ] {
            assert!(rows.contains(&(label, value.to_owned())));
        }
        snapshot.sections.remove("Dots");
        assert!(dots_access_actions(&snapshot).is_empty());
    }

    #[test]
    fn pairing_copy_reports_each_write_without_retaining_a_previous_success() {
        let sample = "synthetic pairing";
        for (write_succeeds, expected) in [
            (false, PairingCopy::Failed),
            (true, PairingCopy::Copied),
            (false, PairingCopy::Failed),
        ] {
            let observed = PairingCopy::write(sample, |text| {
                assert_eq!(text, sample);
                write_succeeds
            });
            assert_eq!(observed, expected);
            assert!(!observed.label().contains(sample));
        }
    }

    #[test]
    fn pairing_expiration_and_debug_do_not_disclose_the_secret() {
        let sample = "synthetic-pairing-placeholder";
        let pairing = Pairing {
            expires_at: 500,
            secret: sample.into(),
        };
        assert!(pairing.active_at(499));
        assert!(!pairing.active_at(500));
        assert!(!pairing.active_at(501));
        assert!(!format!("{pairing:?}").contains(sample));
    }
}

#[cfg(test)]
mod browser_reason_tests {
    use super::*;

    fn control(enabled: bool) -> Control {
        Control {
            label: "Pause isolated browser".into(),
            change: SystemChange::IsolatedBrowserStop,
            enabled,
        }
    }

    #[test]
    fn a_disabled_browser_control_says_why_and_what_to_do() {
        assert_eq!(browser_blocked_reason(&[control(true)], true, false), None);
        for (session, busy, start) in [
            (false, false, "Open a Session first"),
            (true, true, "Wait for the current change"),
            (true, false, "Pause and Resume need"),
        ] {
            assert!(
                browser_blocked_reason(&[control(false)], session, busy)
                    .is_some_and(|reason| reason.starts_with(start))
            );
        }
    }
}
