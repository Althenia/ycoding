use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{
    App, Context, Div, FontWeight, Role, ScrollHandle, Stateful, Window, div, prelude::*, px, rgb,
};

use super::{
    Action as HostAction, Desktop, Root, column, gpui_view, icons, live_control, management,
    panels, shell, ui, view,
};
use crate::gpui_view::SceneProbe;
use crate::presentation::{ShellPalette, tokens};
use crate::ui::{DisplayValue, Intent, Mode, Read};

const MONO: &str = crate::fonts::MONO_FAMILY;
const RAIL_BREAKPOINT: f32 = 760.;
const ACCOUNT_SEARCH: &str = "management-account-search";
const MCP_SEARCH: &str = "management-mcp-search";
const SKILL_SEARCH: &str = "management-skill-search";
const PLUGIN_SEARCH: &str = "management-plugin-search";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Page {
    #[default]
    Overview,
    ProviderRegistry,
    ProviderAccounts,
    McpServers,
    Skills,
    Plugins,
    Dots,
    BrowserTargets,
    MachineManager,
    RuntimeDiagnostics,
    Updates,
}

impl Page {
    pub(super) const ALL: [Self; 11] = [
        Self::Overview,
        Self::ProviderRegistry,
        Self::ProviderAccounts,
        Self::McpServers,
        Self::Skills,
        Self::Plugins,
        Self::Dots,
        Self::BrowserTargets,
        Self::MachineManager,
        Self::RuntimeDiagnostics,
        Self::Updates,
    ];

    pub(super) fn from_screen(id: usize) -> Option<Self> {
        Some(match id {
            101 => Self::Overview,
            102 => Self::ProviderRegistry,
            103 => Self::ProviderAccounts,
            104 => Self::McpServers,
            105 => Self::Skills,
            106 => Self::Plugins,
            107 => Self::Dots,
            108 => Self::BrowserTargets,
            109 => Self::MachineManager,
            110 => Self::RuntimeDiagnostics,
            111 => Self::Updates,
            _ => return None,
        })
    }

    pub(super) fn screen_id(self) -> usize {
        match self {
            Self::Overview => 101,
            Self::ProviderRegistry => 102,
            Self::ProviderAccounts => 103,
            Self::McpServers => 104,
            Self::Skills => 105,
            Self::Plugins => 106,
            Self::Dots => 107,
            Self::BrowserTargets => 108,
            Self::MachineManager => 109,
            Self::RuntimeDiagnostics => 110,
            Self::Updates => 111,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Overview => "System overview",
            Self::ProviderRegistry => "Provider registry",
            Self::ProviderAccounts => "Provider accounts",
            Self::McpServers => "MCP servers",
            Self::Skills => "Skills",
            Self::Plugins => "Plugins",
            Self::Dots => "Dots",
            Self::BrowserTargets => "Browser targets",
            Self::MachineManager => "Machine manager",
            Self::RuntimeDiagnostics => "Runtime diagnostics",
            Self::Updates => "Updates",
        }
    }

    pub(super) fn summary(self) -> &'static str {
        match self {
            Self::Overview => "Connection · Sessions · Projects · Devices",
            Self::ProviderRegistry => "Providers · Models · Profiles · Methods",
            Self::ProviderAccounts => "Profiles · Defaults · OAuth refresh",
            Self::McpServers => "Servers · Resources · Templates",
            Self::Skills => "Installed · Active · Conflict pairs",
            Self::Plugins => "Read-only inventory · Restart to apply",
            Self::Dots => "Access grant · Attachment · Linked threads",
            Self::BrowserTargets => "Paired Chrome · Isolated browser · Live Control",
            Self::MachineManager => "Backend mode · Remote relay · Pairing",
            Self::RuntimeDiagnostics => "Latency samples · Monitoring · Saved permissions",
            Self::Updates => "Desktop version · Check · Install · Restart",
        }
    }

    pub(super) fn icon(self) -> icons::Icon {
        match self {
            Self::Overview => icons::Icon::Inspector,
            Self::ProviderRegistry => icons::Icon::Grid,
            Self::ProviderAccounts => icons::Icon::People,
            Self::McpServers => icons::Icon::Lines,
            Self::Skills => icons::Icon::Check,
            Self::Plugins => icons::Icon::Folder,
            Self::Dots => icons::Icon::Chat,
            Self::BrowserTargets => icons::Icon::Search,
            Self::MachineManager => icons::Icon::Sliders,
            Self::RuntimeDiagnostics => icons::Icon::Gauge,
            Self::Updates => icons::Icon::Refresh,
        }
    }

    pub(super) fn tab(self) -> Option<management::Tab> {
        match self {
            Self::Overview => Some(management::Tab::Status),
            Self::ProviderRegistry | Self::ProviderAccounts => Some(management::Tab::Providers),
            Self::McpServers => Some(management::Tab::Mcp),
            Self::Skills => Some(management::Tab::AgentsSkills),
            Self::Plugins => Some(management::Tab::Plugins),
            Self::Dots => Some(management::Tab::Dots),
            Self::BrowserTargets => Some(management::Tab::Browser),
            Self::MachineManager => Some(management::Tab::RemotePairing),
            Self::RuntimeDiagnostics | Self::Updates => None,
        }
    }

    pub(super) fn missing_notes(self) -> &'static [&'static str] {
        match self {
            Self::Overview => &["runtime.info (daemon uptime and shared-runtime health breakdown)"],
            Self::ProviderRegistry => &["provider.endpoint.create / remove via dedicated form"],
            Self::ProviderAccounts => &[],
            Self::McpServers => &[],
            Self::Skills => &["skill enable/disable toggle (no v5 RPC)"],
            Self::Plugins => &["plugin enable/disable/install/remove (no v5 RPC)"],
            Self::Dots => &[],
            Self::BrowserTargets => &[],
            Self::MachineManager => &["device host OS and architecture metadata"],
            Self::RuntimeDiagnostics => &[
                "runtime.diagnostics (server queue depth, projection delay, active stream count, routing table)",
            ],
            Self::Updates => &["update.rollback"],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ProviderFilter {
    #[default]
    All,
    Connected,
    Available,
}

impl ProviderFilter {
    const ALL: [Self; 3] = [Self::All, Self::Connected, Self::Available];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Connected => "Connected",
            Self::Available => "Available",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SkillFilter {
    #[default]
    All,
    Active,
    Conflicts,
}

impl SkillFilter {
    const ALL: [Self; 3] = [Self::All, Self::Active, Self::Conflicts];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Conflicts => "Conflicts",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Open(Page),
    Back,
    Close,
    Refresh(Page),
    ProviderFilter(ProviderFilter),
    SelectProvider(String),
    SelectAccount(String),
    SelectMcp(String),
    SkillFilter(SkillFilter),
    SelectSkill(String),
    SelectPlugin(String),
    OpenSession(String),
    OpenReleaseNotes,
    OpenLiveControl,
}

#[derive(Default)]
pub(super) struct State {
    origins: Vec<Page>,
    pub(super) open: Option<Page>,
    pub(super) provider_filter: ProviderFilter,
    pub(super) selected_provider: Option<String>,
    pub(super) selected_account: Option<String>,
    pub(super) selected_mcp: Option<String>,
    pub(super) skill_filter: SkillFilter,
    pub(super) selected_skill: Option<String>,
    pub(super) selected_plugin: Option<String>,
    pub(super) rail: ScrollHandle,
    pub(super) rail_page: Option<usize>,
    scroll: [ScrollHandle; Page::ALL.len()],
}

impl State {
    fn select(&mut self, page: Page) {
        self.origins.clear();
        self.open = Some(page);
    }

    fn drill_into(&mut self, page: Page) {
        if let Some(previous) = self.open
            && previous != page
        {
            self.origins.push(previous);
        }
        self.open = Some(page);
    }

    fn back(&mut self) -> Option<Page> {
        let previous = self.origins.pop()?;
        self.open = Some(previous);
        Some(previous)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tone {
    Accent,
    Success,
    Warning,
    Danger,
    Neutral,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OverviewSummary {
    connection_label: &'static str,
    connection_tone: Tone,
    connection_detail: String,
    mode_label: &'static str,
    sessions_total: usize,
    sessions_running: usize,
    sessions_waiting: usize,
    projects_total: usize,
    models_total: Option<usize>,
    providers_note: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProviderSummary {
    id: String,
    name: String,
    built_in: bool,
    connected: bool,
    model_count: usize,
    profile_count: usize,
    methods: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AccountSummary {
    key: String,
    provider_id: String,
    provider_name: String,
    id: String,
    label: String,
    kind: String,
    status: String,
    default_label: &'static str,
    can_refresh: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct McpSummary {
    key: String,
    kind: &'static str,
    name: String,
    detail: String,
    state: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SkillActivation {
    Active { activated_by: Option<String> },
    Inactive { reason: Option<String> },
    Available,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SkillSummary {
    id: String,
    name: String,
    source: Option<String>,
    scope: Option<String>,
    slash: Option<bool>,
    autoinvoke: Option<bool>,
    activation: SkillActivation,
    conflict: bool,
    conflict_ids: Vec<String>,
    description: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct UpdatesSummary {
    current_version: &'static str,
    status_label: &'static str,
    status_tone: Tone,
    detail: String,
    latest_version: Option<String>,
    notes: Option<String>,
    can_check: bool,
    can_install: bool,
    can_restart: bool,
    can_disconnect: bool,
    has_release_url: bool,
    blocker: Option<String>,
}

fn connection_summary(phase: &ui::ConnectionPhase) -> (&'static str, Tone, String) {
    match phase {
        ui::ConnectionPhase::Ready {
            revision,
            version,
            pid,
        } => (
            "Connected",
            Tone::Success,
            format!("v{version} · PID {pid} · rev {revision}"),
        ),
        ui::ConnectionPhase::Connecting => (
            "Connecting",
            Tone::Warning,
            "Opening backend session".into(),
        ),
        ui::ConnectionPhase::Reconnecting => (
            "Reconnecting",
            Tone::Warning,
            "Restoring backend session".into(),
        ),
        ui::ConnectionPhase::Disconnecting => (
            "Disconnecting",
            Tone::Warning,
            "Closing backend session".into(),
        ),
        ui::ConnectionPhase::Failed(cause) => ("Connection failed", Tone::Danger, cause.clone()),
        ui::ConnectionPhase::Idle => ("Not connected", Tone::Neutral, "No active backend".into()),
    }
}

fn overview_summary(state: &ui::State) -> OverviewSummary {
    let (connection_label, connection_tone, connection_detail) =
        connection_summary(&state.connection.phase);
    let revision = state.connection.revision();
    let sessions = view::visible(&state.sessions, revision)
        .map(|page| page.items.as_slice())
        .unwrap_or(&[]);
    let projects_total = view::visible(&state.projects, revision).map_or(0, Vec::len);
    let models_total = view::visible(&state.models, revision).map(|catalog| catalog.items.len());
    let providers_note = state.connection.cause.clone();
    OverviewSummary {
        connection_label,
        connection_tone,
        connection_detail,
        mode_label: match state.settings.mode {
            Mode::Own => "Own backend",
            Mode::Shared => "Shared backend",
        },
        sessions_total: sessions.len(),
        sessions_running: sessions.iter().filter(|row| row.running).count(),
        sessions_waiting: sessions.iter().filter(|row| row.waiting).count(),
        projects_total,
        models_total,
        providers_note,
    }
}

fn provider_items(
    system: Option<&ui::SystemView>,
    catalog: Option<&ui::ModelCatalog>,
    query: &str,
    filter: ProviderFilter,
) -> Vec<ProviderSummary> {
    let mut models_by_provider: BTreeMap<&str, usize> = BTreeMap::new();
    if let Some(catalog) = catalog {
        for item in &catalog.items {
            *models_by_provider
                .entry(item.identity.provider_id.as_str())
                .or_insert(0) += 1;
        }
    }
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    if let Some(view) = system {
        let (built_in, custom) = management::provider_registry(view);
        for (is_builtin, entries) in [(true, built_in), (false, custom)] {
            for entry in entries {
                seen.insert(entry.id.to_owned());
                let connections =
                    management::rows(management::property(entry.value, "connections"));
                let methods = management::rows(management::property(entry.value, "methods"))
                    .iter()
                    .filter_map(|method| {
                        management::text(method, "label")
                            .or_else(|| management::text(method, "type"))
                            .map(str::to_owned)
                    })
                    .collect::<Vec<_>>();
                let connected = !connections.is_empty();
                let model_count = models_by_provider.get(entry.id).copied().unwrap_or(0);
                items.push(ProviderSummary {
                    id: entry.id.to_owned(),
                    name: entry.name.to_owned(),
                    built_in: is_builtin,
                    connected,
                    model_count,
                    profile_count: connections.len(),
                    methods,
                });
            }
        }
    }
    for (id, count) in models_by_provider {
        if seen.contains(id) || ycoding_schema::provider::is_retired(id) {
            continue;
        }
        items.push(ProviderSummary {
            id: id.to_owned(),
            name: management::provider_display_name(id, system).to_owned(),
            built_in: management::is_builtin_provider(id),
            connected: false,
            model_count: count,
            profile_count: 0,
            methods: Vec::new(),
        });
    }
    let term = query.trim().to_lowercase();
    items.retain(|item| {
        let match_filter = match filter {
            ProviderFilter::All => true,
            ProviderFilter::Connected => item.connected,
            ProviderFilter::Available => !item.connected,
        };
        if !match_filter {
            return false;
        }
        term.is_empty()
            || management::provider_matches(&item.name, &item.id, &term)
            || item
                .methods
                .iter()
                .any(|method| method.to_lowercase().contains(&term))
    });
    items.sort_by(|left, right| {
        right
            .connected
            .cmp(&left.connected)
            .then_with(|| right.built_in.cmp(&left.built_in))
            .then_with(|| left.name.cmp(&right.name))
    });
    items
}

fn account_items(system: Option<&ui::SystemView>, query: &str) -> Vec<AccountSummary> {
    let Some(view) = system else {
        return Vec::new();
    };
    let term = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for provider in management::rows(view.sections.get("Providers")) {
        let Some(provider_id) = management::text(provider, "id") else {
            continue;
        };
        if ycoding_schema::provider::is_retired(provider_id) {
            continue;
        }
        let provider_name = management::provider_display_name(provider_id, Some(view));
        for connection in management::rows(management::property(provider, "connections")) {
            let Some(id) = management::text(connection, "id") else {
                continue;
            };
            let label = management::text(connection, "label")
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(id);
            let kind = management::text(connection, "kind").unwrap_or("Unknown type");
            let status = management::text(connection, "status").unwrap_or("No status");
            let default_label = management::CredentialDefault::from_row(connection).label();
            let can_refresh =
                management::text(connection, "type") == Some("credential") && kind == "oauth";
            let haystack = format!("{provider_name} {provider_id} {label} {id} {kind} {status}")
                .to_lowercase();
            if !term.is_empty() && !haystack.contains(&term) {
                continue;
            }
            rows.push(AccountSummary {
                key: format!("{provider_id}:{id}"),
                provider_id: provider_id.to_owned(),
                provider_name: provider_name.to_owned(),
                id: id.to_owned(),
                label: label.to_owned(),
                kind: kind.to_owned(),
                status: status.to_owned(),
                default_label,
                can_refresh,
            });
        }
    }
    rows
}

fn mcp_items(system: Option<&ui::SystemView>, query: &str) -> Vec<McpSummary> {
    let Some(view) = system else {
        return Vec::new();
    };
    let term = query.trim().to_lowercase();
    let mut items = Vec::new();
    for server in management::rows(view.sections.get("MCP servers")) {
        let name = management::text(server, "name").unwrap_or("Unnamed server");
        let state = management::text(server, "status")
            .or_else(|| management::text(server, "state"))
            .unwrap_or("No status");
        let detail = management::text(server, "url")
            .or_else(|| management::text(server, "command"))
            .or_else(|| management::text(server, "transport"))
            .unwrap_or("Server entry");
        let haystack = format!("server {name} {state} {detail}").to_lowercase();
        if term.is_empty() || haystack.contains(&term) {
            items.push(McpSummary {
                key: format!("server:{name}"),
                kind: "Server",
                name: name.to_owned(),
                detail: detail.to_owned(),
                state: state.to_owned(),
            });
        }
    }
    for (section, kind) in [("MCP resources", "Resource"), ("MCP templates", "Template")] {
        for row in management::rows(view.sections.get(section)) {
            let name = management::text(row, "name")
                .or_else(|| management::text(row, "uri"))
                .unwrap_or("Unnamed entry");
            let detail = management::text(row, "uri")
                .or_else(|| management::text(row, "description"))
                .unwrap_or("Advertised entry");
            let haystack = format!("{kind} {name} {detail}").to_lowercase();
            if term.is_empty() || haystack.contains(&term) {
                items.push(McpSummary {
                    key: format!("{kind}:{name}:{detail}"),
                    kind,
                    name: name.to_owned(),
                    detail: detail.to_owned(),
                    state: "advertised".to_owned(),
                });
            }
        }
    }
    items
}

fn skill_source_label(source: Option<&str>) -> &'static str {
    match source {
        Some("builtin") => "Built-in",
        Some("project") => "Project",
        Some("global") => "Global",
        Some("directory") => "Directory",
        Some("url") => "URL",
        _ => "Not provided",
    }
}

fn skill_scope_label(scope: Option<&str>) -> &'static str {
    match scope {
        Some("project") => "Project",
        Some("global") => "Global",
        _ => "Not provided",
    }
}

fn skill_invocation_label(slash: Option<bool>, autoinvoke: Option<bool>) -> &'static str {
    match (slash, autoinvoke) {
        (Some(true), Some(true)) => "Slash · Auto-invoke",
        (Some(true), Some(false)) => "Slash · Manual",
        (Some(true), None) => "Slash",
        (Some(false), Some(true)) | (None, Some(true)) => "Auto-invoke",
        (Some(false), Some(false)) | (None, Some(false)) => "Manual",
        (Some(false), None) | (None, None) => "Not provided",
    }
}

fn skill_activation_badge(item: &SkillSummary) -> (&'static str, Tone) {
    if item.conflict {
        return ("Conflict", Tone::Warning);
    }
    match item.activation {
        SkillActivation::Active { .. } => ("Active", Tone::Success),
        SkillActivation::Inactive { .. } => ("Inactive", Tone::Warning),
        SkillActivation::Available => ("Available", Tone::Neutral),
    }
}

fn skill_activation_detail(activation: &SkillActivation) -> String {
    match activation {
        SkillActivation::Active {
            activated_by: Some(by),
        } => format!("Active ({})", view::safe_text(by)),
        SkillActivation::Active { activated_by: None } => "Active".into(),
        SkillActivation::Inactive {
            reason: Some(reason),
        } => format!("Inactive ({})", view::safe_text(reason)),
        SkillActivation::Inactive { reason: None } => "Inactive".into(),
        SkillActivation::Available => "Available (not active in this Session)".into(),
    }
}

fn plugin_kind_label(kind: Option<&str>) -> &'static str {
    match kind {
        Some("builtin") => "Built-in",
        Some("extension") => "Extension",
        _ => "Not provided",
    }
}

fn filter_plugins<'a>(
    entries: &'a [management::PluginEntry<'a>],
    query: &str,
) -> Vec<&'a management::PluginEntry<'a>> {
    let term = query.trim().to_lowercase();
    entries
        .iter()
        .filter(|entry| {
            if term.is_empty() {
                return true;
            }
            if entry.id.to_lowercase().contains(&term) {
                return true;
            }
            if let Some(kind) = entry.kind
                && (kind.to_lowercase().contains(&term)
                    || plugin_kind_label(Some(kind)).to_lowercase().contains(&term))
            {
                return true;
            }
            entry
                .tools
                .as_ref()
                .is_some_and(|tools| tools.iter().any(|tool| tool.to_lowercase().contains(&term)))
        })
        .collect()
}

fn display_flag(row: &DisplayValue, key: &str) -> Option<bool> {
    match management::property(row, key) {
        Some(DisplayValue::Flag(flag)) => Some(*flag),
        _ => None,
    }
}

fn skill_items(
    system: Option<&ui::SystemView>,
    query: &str,
    filter: SkillFilter,
) -> (Vec<SkillSummary>, usize) {
    let Some(view) = system else {
        return (Vec::new(), 0);
    };
    let mut active_conflicts = BTreeSet::new();
    for control in management::skill_choices(view, None) {
        if let ui::SystemChange::ResolveSkillConflict { winner, loser } = control.change {
            active_conflicts.insert(winner);
            active_conflicts.insert(loser);
        }
    }

    struct SessionSkillEntry {
        id: String,
        name: String,
        activation: SkillActivation,
        conflict_ids: Vec<String>,
    }

    let mut session_order = Vec::new();
    let mut session_map: BTreeMap<String, SessionSkillEntry> = BTreeMap::new();
    for row in management::rows(view.sections.get("Session skills")) {
        let Some(id) = management::text(row, "id").filter(|id| !id.trim().is_empty()) else {
            continue;
        };
        let name = management::text(row, "name")
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id);
        let activation = match management::text(row, "state") {
            Some("active") => SkillActivation::Active {
                activated_by: management::text(row, "activatedBy")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
            },
            Some("inactive") => SkillActivation::Inactive {
                reason: management::text(row, "inactiveReason")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
            },
            _ => SkillActivation::Available,
        };
        let mut conflict_ids = Vec::new();
        for conflict in management::rows(management::property(row, "conflicts")) {
            if management::text(conflict, "type") == Some("skill")
                && let Some(other) =
                    management::text(conflict, "id").filter(|id| !id.trim().is_empty())
                && !conflict_ids.iter().any(|existing| existing == other)
            {
                conflict_ids.push(other.to_owned());
            }
        }
        if !session_map.contains_key(id) {
            session_order.push(id.to_owned());
        }
        session_map.insert(
            id.to_owned(),
            SessionSkillEntry {
                id: id.to_owned(),
                name: name.to_owned(),
                activation,
                conflict_ids,
            },
        );
    }

    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for row in management::rows(view.sections.get("Skills")) {
        let Some(id) = management::text(row, "id").filter(|id| !id.trim().is_empty()) else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let (session_name, activation, mut conflict_ids) = match session_map.remove(id) {
            Some(entry) => (Some(entry.name), entry.activation, entry.conflict_ids),
            None => (None, SkillActivation::Available, Vec::new()),
        };
        let name = management::text(row, "name")
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .or(session_name)
            .unwrap_or_else(|| id.to_owned());
        let description = management::text(row, "description").unwrap_or("");
        let source = management::text(row, "source")
            .filter(|s| matches!(*s, "builtin" | "project" | "global" | "directory" | "url"))
            .map(str::to_owned);
        let scope = management::text(row, "scope")
            .filter(|s| matches!(*s, "project" | "global"))
            .map(str::to_owned);
        let slash = display_flag(row, "slash");
        let autoinvoke = display_flag(row, "autoinvoke");
        if let Some(conflicts) = management::property(row, "conflicts") {
            let skills_list = management::property(conflicts, "skills");
            for entry in management::rows(skills_list) {
                if let DisplayValue::Text(other) = entry
                    && !other.trim().is_empty()
                    && !conflict_ids.iter().any(|existing| existing == other)
                {
                    conflict_ids.push(other.clone());
                }
            }
        }
        let conflict = active_conflicts.contains(id) || !conflict_ids.is_empty();
        items.push(SkillSummary {
            id: id.to_owned(),
            name,
            source,
            scope,
            slash,
            autoinvoke,
            activation,
            conflict,
            conflict_ids,
            description: description.to_owned(),
        });
    }

    for id in session_order {
        if let Some(entry) = session_map.remove(&id)
            && seen.insert(entry.id.clone())
        {
            let conflict = active_conflicts.contains(&entry.id) || !entry.conflict_ids.is_empty();
            items.push(SkillSummary {
                id: entry.id,
                name: entry.name,
                source: None,
                scope: None,
                slash: None,
                autoinvoke: None,
                activation: entry.activation,
                conflict,
                conflict_ids: entry.conflict_ids,
                description: String::new(),
            });
        }
    }

    let conflict_count = items.iter().filter(|item| item.conflict).count();
    let term = query.trim().to_lowercase();
    items.retain(|item| {
        let match_filter = match filter {
            SkillFilter::All => true,
            SkillFilter::Active => matches!(item.activation, SkillActivation::Active { .. }),
            SkillFilter::Conflicts => item.conflict,
        };
        if !match_filter {
            return false;
        }
        if term.is_empty() {
            return true;
        }
        let (badge, _) = skill_activation_badge(item);
        let haystack = format!(
            "{} {} {} {} {} {} {} {} {}",
            item.name,
            item.id,
            item.source.as_deref().unwrap_or(""),
            skill_source_label(item.source.as_deref()),
            item.scope.as_deref().unwrap_or(""),
            skill_scope_label(item.scope.as_deref()),
            skill_invocation_label(item.slash, item.autoinvoke),
            badge,
            item.description,
        )
        .to_lowercase();
        haystack.contains(&term)
            || item
                .conflict_ids
                .iter()
                .any(|id| id.to_lowercase().contains(&term))
    });
    (items, conflict_count)
}

fn dots_origin_sessions(sessions: &[ui::SessionRow]) -> Vec<&ui::SessionRow> {
    sessions
        .iter()
        .filter(|row| {
            row.origin
                .as_deref()
                .is_some_and(|origin| origin == "dots" || origin.starts_with("dots-"))
        })
        .collect()
}

fn browser_rows(
    system: Option<&ui::SystemView>,
    interaction: Option<&crate::interaction::View>,
) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(view) = system {
        for section in [
            "Paired browser",
            "Paired browser tabs",
            "Isolated browser",
            "Isolated browser tabs",
        ] {
            if let Some(value) = view.sections.get(section) {
                rows.push((section, view::display(value)));
            }
        }
    }
    if let Some(interaction) = interaction {
        let status = match &interaction.status {
            Read::Ready(status) => format!("{status:?}"),
            Read::Loading => "Reading live control…".into(),
            Read::Failed(error) => format!("Failed: {}", view::safe_text(error)),
            Read::Unavailable => "Not loaded".into(),
        };
        rows.push(("Live Control", status));
        rows.push((
            "Local target access",
            if interaction.local { "Local" } else { "Remote" }.into(),
        ));
    }
    rows
}

fn updates_summary(
    updates: &ui::DesktopUpdates,
    phase: &ui::ConnectionPhase,
    relaunch_blocked: bool,
    relaunch_attempted: bool,
) -> UpdatesSummary {
    let current_version = crate::application::APP_VERSION;
    let check_blocked = updates.checking || updates.installing || updates.installed.is_some();
    if let Some(release) = &updates.latest {
        let blocker = updates.install_blocker(phase).map(str::to_owned);
        let can_disconnect = release.desktop_artifacts_listed
            && crate::updates::supported()
            && !matches!(phase, ui::ConnectionPhase::Idle)
            && !updates.installing
            && updates.installed.is_none();
        let (status_label, status_tone, detail) = if updates.installed.is_some() {
            let suffix = if relaunch_blocked {
                "Finish or stash unsaved work before restarting."
            } else if relaunch_attempted {
                "Restarting Desktop. If it stays open, quit and reopen to finish."
            } else {
                "Restart Desktop to finish."
            };
            (
                "Ready to restart",
                Tone::Success,
                format!("Installed v{}. {suffix}", release.version),
            )
        } else if updates.installing {
            (
                "Installing",
                Tone::Warning,
                "Verifying and installing Desktop, terminal and runtime…".into(),
            )
        } else if release.available {
            (
                "Update available",
                Tone::Accent,
                format!("Desktop, terminal and runtime · v{}", release.version),
            )
        } else {
            (
                "Up to date",
                Tone::Success,
                format!(
                    "No newer Desktop release reported · v{} is latest",
                    release.version
                ),
            )
        };
        let notes = (!release.notes.trim().is_empty()).then(|| release.notes.clone());
        return UpdatesSummary {
            current_version,
            status_label,
            status_tone,
            detail,
            latest_version: Some(release.version.clone()),
            notes,
            can_check: !check_blocked,
            can_install: release.available
                && !updates.checking
                && !updates.installing
                && updates.installed.is_none()
                && blocker.is_none()
                && !relaunch_blocked,
            can_restart: updates.installed.is_some() && !relaunch_blocked && !relaunch_attempted,
            can_disconnect,
            has_release_url: !release.release_url.trim().is_empty(),
            blocker: if updates.installed.is_none() && !updates.installing && relaunch_blocked {
                Some("Finish or stash unsaved work before installing the update.".into())
            } else {
                blocker
            },
        };
    }
    if updates.checking {
        return UpdatesSummary {
            current_version,
            status_label: "Checking",
            status_tone: Tone::Warning,
            detail: "Checking for updates…".into(),
            latest_version: None,
            notes: None,
            can_check: false,
            can_install: false,
            can_restart: false,
            can_disconnect: false,
            has_release_url: false,
            blocker: None,
        };
    }
    if let Some(error) = &updates.error {
        return UpdatesSummary {
            current_version,
            status_label: "Check failed",
            status_tone: Tone::Danger,
            detail: error.clone(),
            latest_version: None,
            notes: None,
            can_check: !check_blocked,
            can_install: false,
            can_restart: false,
            can_disconnect: false,
            has_release_url: false,
            blocker: None,
        };
    }
    UpdatesSummary {
        current_version,
        status_label: "Not checked",
        status_tone: Tone::Neutral,
        detail: "Not checked yet.".into(),
        latest_version: None,
        notes: None,
        can_check: !check_blocked,
        can_install: false,
        can_restart: false,
        can_disconnect: false,
        has_release_url: false,
        blocker: None,
    }
}

fn state_mark(label: impl Into<gpui::SharedString>, tone: Tone, palette: ShellPalette) -> Div {
    let (ink, dot) = match tone {
        Tone::Accent => (palette.current_ink, palette.accent_graphic),
        Tone::Success => (palette.success_ink, palette.success_graphic),
        Tone::Warning => (palette.warning_ink, palette.warning_graphic),
        Tone::Danger => (palette.danger_ink, palette.danger_graphic),
        Tone::Neutral => (palette.secondary_ink, palette.tertiary_ink),
    };
    shell::state_mark(label, ink, dot)
}

fn card(palette: ShellPalette) -> Div {
    shell::paper(column(), palette)
        .min_w_0()
        .p(px(18.))
        .gap(px(10.))
}

fn stat_card(label: &str, value: String, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(140.))
        .gap(px(4.))
        .px(px(16.))
        .py(px(14.))
        .rounded(px(tokens::RADIUS_CARD))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.chrome))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(rgb(palette.secondary_ink))
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .font_family(crate::fonts::SANS_FAMILY)
                .text_size(px(22.))
                .line_height(px(28.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .child(value),
        )
}

fn fact_row(label: &str, value: String, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_3()
        .min_w_0()
        .py(px(4.))
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .w(px(190.))
                .flex_none()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(160.))
                .font_family(crate::fonts::SANS_FAMILY)
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(rgb(palette.ink))
                .child(value),
        )
}

fn note_box(text: impl Into<gpui::SharedString>, palette: ShellPalette) -> Div {
    div()
        .min_w_0()
        .px(px(14.))
        .py(px(12.))
        .rounded(px(tokens::RADIUS_CARD))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.recess))
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.into())
}

fn unavailable_ops_note(page: Page, palette: ShellPalette) -> Option<Div> {
    let notes = page.missing_notes();
    if notes.is_empty() {
        return None;
    }
    let mut box_el = column()
        .min_w_0()
        .gap(px(6.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(tokens::RADIUS_CARD))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.recess))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.secondary_ink))
                .child("UNSUPPORTED IN CURRENT V5 CONTRACT"),
        );
    for item in notes {
        box_el = box_el.child(
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(rgb(palette.secondary_ink))
                .child(format!("· {item}")),
        );
    }
    Some(box_el)
}

fn action_btn(
    id: impl Into<String>,
    label: impl Into<String>,
    pressed: Option<bool>,
    emphasis: bool,
    palette: ShellPalette,
    activate: impl Fn() + 'static,
) -> Stateful<Div> {
    let label = label.into();
    shell::text_action(
        gpui_view::action_button(id.into(), label.clone(), label, pressed, Rc::new(activate)),
        palette,
    )
    .flex_none()
    .justify_center()
    .whitespace_nowrap()
    .h(px(32.))
    .font_weight(if emphasis {
        FontWeight::BOLD
    } else {
        FontWeight::MEDIUM
    })
}

fn disabled_btn(id: impl Into<String>, label: &str, palette: ShellPalette) -> Stateful<Div> {
    gpui_view::disabled_button(id.into(), label, label.to_owned())
        .h(px(32.))
        .px_2()
        .py_0()
        .rounded(px(tokens::RADIUS_CONTROL))
        .text_size(px(12.))
        .text_color(rgb(palette.tertiary_ink))
        .opacity(0.6)
}

fn body_row_button(
    id: String,
    active: bool,
    palette: ShellPalette,
    content: Div,
    activate: impl Fn() + 'static,
) -> Stateful<Div> {
    gpui_view::action_button_with_body(id.clone(), content, id, Some(active), Rc::new(activate))
        .w_full()
        .justify_start()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(tokens::RADIUS_CONTROL))
        .border_b_1()
        .border_color(rgb(palette.divider))
        .when(active, |row| row.bg(rgb(palette.selected)))
        .hover(move |style| style.bg(rgb(palette.hover)))
}

fn format_display_fallback(value: Option<&DisplayValue>) -> String {
    value.map_or_else(|| "No value".into(), view::display)
}

impl Desktop {
    pub(super) fn open_management_screen(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let Some(page) = Page::from_screen(id) else {
            return;
        };
        if self.management_console.open.is_none() {
            self.system_opener = window.focused(cx);
        }
        self.management_console.select(page);
        self.show_management_detail(page, window, cx);
    }

    fn show_management_detail(&mut self, page: Page, window: &mut Window, cx: &mut Context<Root>) {
        self.settings_list_open = false;
        if let Some(tab) = page.tab() {
            self.open_system(tab);
        } else if self.system.is_some() {
            self.system = None;
            self.clear_pairing_disclosure();
            self.reset_service_form();
        }
        if page == Page::RuntimeDiagnostics {
            self.monitoring_open = true;
            self.latency_log_open = true;
            if self.state.connection.revision().is_some() {
                self.sync_backend_settings(false);
            }
        }
        window.focus(&self.system_close_focus, cx);
    }

    pub(super) fn close_management(&mut self, window: &mut Window, cx: &mut App) {
        self.management_console.open = None;
        self.settings_list_open = false;
        if self.system.is_some() {
            self.system = None;
            self.clear_pairing_disclosure();
            self.inputs.remove("browser-url");
            self.reset_service_form();
        }
        let focus = self
            .system_opener
            .take()
            .unwrap_or_else(|| self.focus.clone());
        window.focus(&focus, cx);
    }

    pub(super) fn management_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        match action {
            Action::Open(page) => {
                self.management_console.drill_into(page);
                self.show_management_detail(page, window, cx);
            }
            Action::Back => {
                if let Some(page) = self.management_console.back() {
                    self.show_management_detail(page, window, cx);
                }
            }
            Action::Close if self.settings_list_open => {
                self.settings_list_open = false;
                window.focus(&self.system_close_focus, cx);
            }
            Action::Close => self.close_management(window, cx),
            Action::Refresh(page) => match page {
                Page::RuntimeDiagnostics => self.sync_backend_settings(true),
                Page::Updates => {
                    self.handle(HostAction::Intent(Intent::CheckForUpdates), window, cx)
                }
                other => {
                    if let Some(tab) = other.tab() {
                        if tab == management::Tab::RemotePairing {
                            if let Some(revision) = self.state.connection.revision() {
                                self.refresh_remote_pairing(revision);
                            }
                        } else if tab == management::Tab::Providers {
                            if !self.state.system_busy
                                && let Some(revision) = self.state.connection.revision()
                            {
                                self.write(Intent::ReadService {
                                    revision,
                                    source: self.system_source(),
                                    service: ui::Service::Providers,
                                    refresh: true,
                                });
                            }
                        } else {
                            self.open_system(tab);
                        }
                    }
                }
            },
            Action::ProviderFilter(filter) => self.management_console.provider_filter = filter,
            Action::SelectProvider(id) => self.management_console.selected_provider = Some(id),
            Action::SelectAccount(key) => self.management_console.selected_account = Some(key),
            Action::SelectMcp(key) => self.management_console.selected_mcp = Some(key),
            Action::SkillFilter(filter) => self.management_console.skill_filter = filter,
            Action::SelectSkill(id) => self.management_console.selected_skill = Some(id),
            Action::SelectPlugin(id) => self.management_console.selected_plugin = Some(id),
            Action::OpenSession(session_id) => {
                if let Some(revision) = self.state.connection.revision() {
                    self.management_console.open = None;
                    self.system = None;
                    self.dispatch(Intent::SelectSession {
                        revision,
                        session_id,
                    });
                }
            }
            Action::OpenReleaseNotes => {
                if let Some(release) = &self.state.desktop_update.latest
                    && !release.release_url.trim().is_empty()
                {
                    cx.open_url(&release.release_url);
                }
            }
            Action::OpenLiveControl => {
                self.handle(HostAction::Live(live_control::Action::Toggle), window, cx);
            }
        }
    }

    pub(super) fn management_panel(
        &mut self,
        page: Page,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        let width = f32::from(window.viewport_size().width);
        let wide = width > RAIL_BREAKPOINT;
        let mut shell_el = div()
            .id("management-console")
            .scene_probe("management-console")
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0();
        if wide || self.settings_list_open {
            shell_el = shell_el.child(self.settings_navigation(window, cx, palette));
            if !wide {
                return shell_el;
            }
        }
        let gutter = if wide {
            (width * 0.051).clamp(22., 100.)
        } else {
            18.
        };
        let state = self.state.clone();
        let revision = state.connection.revision();
        let system = revision.and_then(|rev| {
            view::visible(&state.system, Some(rev))
                .filter(|view| view.source == self.system_source())
        });
        let catalog = revision.and_then(|rev| view::visible(&state.models, Some(rev)));
        let backend_settings =
            revision.and_then(|rev| view::visible(&state.backend_settings, Some(rev)));
        let sessions = revision
            .and_then(|rev| view::visible(&state.sessions, Some(rev)))
            .map(|page| page.items.as_slice())
            .unwrap_or(&[]);

        let mut header_actions = div().flex().flex_wrap().items_center().gap_2();
        if page != Page::Updates {
            if state.system_busy || (page == Page::MachineManager && state.remote_pending.is_some())
            {
                header_actions = header_actions.child(disabled_btn(
                    "management-refresh-disabled",
                    "Refresh",
                    palette,
                ));
            } else {
                header_actions = header_actions.child(self.icon_button(
                    "management-refresh",
                    "Refresh",
                    icons::Icon::Refresh,
                    palette,
                    HostAction::Management(Action::Refresh(page)),
                ));
            }
        }
        header_actions = header_actions.child(
            self.icon_button(
                "management-close",
                "Close management",
                icons::Icon::Close,
                palette,
                HostAction::Management(Action::Close),
            )
            .track_focus(&self.system_close_focus),
        );

        let mut body = column()
            .id(format!("management-page-{}", page.screen_id()))
            .scene_probe(&format!("management-page-{}", page.screen_id()))
            .w_full()
            .max_w(px(945. + 2. * gutter))
            .mx_auto()
            .px(px(gutter))
            .pt(px(if wide {
                (width * 0.04).clamp(26., 55.)
            } else {
                24.
            }))
            .pb(px(if wide { 72. } else { 50. }))
            .gap(px(if wide { 25. } else { 14. }))
            .when(!wide, |body| {
                body.child(div().flex().child(self.button(
                    "management-back",
                    "All pages",
                    None,
                    HostAction::SettingsPage(0),
                )))
            })
            .when_some(self.management_console.origins.last(), |body, origin| {
                body.child(div().flex().child(self.button(
                    "management-origin",
                    format!("Back to {}", origin.label()),
                    None,
                    HostAction::Management(Action::Back),
                )))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap_3()
                    .child(panels::page_head("Management", page.label(), palette))
                    .child(header_actions),
            );

        if let Some(tab) = page.tab()
            && tab.service().is_some()
            && state.chat.session.is_none()
        {
            body = body.child(div().flex().child(action_btn(
                "management-folder",
                "Choose working folder",
                None,
                false,
                palette,
                {
                    let tx = self.sender.clone();
                    move || {
                        let _ = tx.try_send(HostAction::ChooseFolder);
                    }
                },
            )));
        }

        let section_content = match page {
            Page::Overview => self.render_overview(&state, palette),
            Page::ProviderRegistry => {
                self.render_provider_registry(&state, system, catalog, window, cx, palette)
            }
            Page::ProviderAccounts => self.render_provider_accounts(system, window, cx, palette),
            Page::McpServers => self.render_mcp_servers(&state, system, window, cx, palette),
            Page::Skills => self.render_skills(&state, revision, system, window, cx, palette),
            Page::Plugins => self.render_plugins(&state, system, window, cx, palette),
            Page::Dots => self.render_dots(&state, revision, system, sessions, palette),
            Page::BrowserTargets => {
                self.render_browser_targets(&state, revision, system, window, cx, palette)
            }
            Page::MachineManager => {
                self.render_machine_manager(&state, revision, system, backend_settings, palette)
            }
            Page::RuntimeDiagnostics => self.render_diagnostics(&state, backend_settings, palette),
            Page::Updates => self.render_updates(&state, palette),
        };
        body = body.child(section_content);
        if let Some(missing) = unavailable_ops_note(page, palette) {
            body = body.child(missing);
        }

        shell_el.child(
            div()
                .id("management-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .track_scroll(&self.management_console.scroll[page.screen_id() - 101])
                .child(body),
        )
    }

    fn render_overview(&self, state: &ui::State, palette: ShellPalette) -> Div {
        let summary = overview_summary(state);
        let mut band = card(palette)
            .child(state_mark(
                summary.connection_label,
                summary.connection_tone,
                palette,
            ))
            .child(
                div()
                    .font_family(crate::fonts::SANS_FAMILY)
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(summary.mode_label),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(summary.connection_detail),
            );
        if let Some(cause) = summary.providers_note {
            band = band.child(note_box(view::safe_text(&cause), palette));
        }

        let stats = div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .child(stat_card(
                "Sessions",
                summary.sessions_total.to_string(),
                palette,
            ))
            .child(stat_card(
                "Running",
                summary.sessions_running.to_string(),
                palette,
            ))
            .child(stat_card(
                "Waiting",
                summary.sessions_waiting.to_string(),
                palette,
            ))
            .child(stat_card(
                "Projects",
                summary.projects_total.to_string(),
                palette,
            ))
            .child(stat_card(
                "Models",
                summary
                    .models_total
                    .map_or_else(|| "Not loaded".into(), |count| count.to_string()),
                palette,
            ));

        let mut grid = div().flex().flex_wrap().gap(px(12.));
        for page in Page::ALL.into_iter().skip(1) {
            let tx = self.sender.clone();
            let tile = gpui_view::action_button_with_body(
                format!("management-card-{}", page.screen_id()),
                column()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icons::icon(page.icon(), 16., palette.accent_graphic))
                            .child(
                                div()
                                    .font_family(crate::fonts::SANS_FAMILY)
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child(page.label()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(page.summary()),
                    ),
                page.label().into(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(HostAction::Management(Action::Open(page)));
                }),
            )
            .flex_1()
            .min_w(px(220.))
            .p(px(16.))
            .justify_start()
            .rounded(px(tokens::RADIUS_CARD))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .hover(move |style| style.bg(rgb(palette.hover)));
            grid = grid.child(tile);
        }

        column().gap(px(16.)).child(band).child(stats).child(grid)
    }

    fn render_provider_registry(
        &mut self,
        state: &ui::State,
        system: Option<&ui::SystemView>,
        catalog: Option<&ui::ModelCatalog>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let query = self.field_text("service-provider-search");
        let filter = self.management_console.provider_filter;
        let items = provider_items(system, catalog, &query, filter);
        let selected_id = self
            .management_console
            .selected_provider
            .as_deref()
            .filter(|id| items.iter().any(|item| item.id == *id))
            .or_else(|| items.first().map(|item| item.id.as_str()))
            .map(str::to_owned);

        let mut filters = div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .p(px(3.))
            .rounded(px(tokens::RADIUS_CONTROL))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome));
        for mode in ProviderFilter::ALL {
            let active = mode == filter;
            filters = filters.child(panels::choice(
                self.button(
                    format!("management-provider-filter-{}", mode.label()),
                    mode.label(),
                    Some(active),
                    HostAction::Management(Action::ProviderFilter(mode)),
                ),
                active,
                palette,
            ));
        }

        let mut section = column().gap(px(14.)).child(filters);
        if let Some(notice) = &state.service_notice {
            section = section.child(note_box(view::safe_text(notice), palette));
        }
        if state.system_busy {
            section = section.child(note_box("Applying service action…", palette));
        }
        if items.is_empty() {
            section = section.child(note_box(
                if system.is_none() {
                    view::unavailable(&state.system, "Providers")
                } else {
                    "No providers match the current filter.".into()
                },
                palette,
            ));
        } else {
            let mut list = card(palette).gap(px(2.));
            for item in &items {
                let active = selected_id.as_deref() == Some(item.id.as_str());
                let tx = self.sender.clone();
                let id = item.id.clone();
                list = list.child(body_row_button(
                    format!("management-provider-{}", item.id),
                    active,
                    palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            column()
                                .gap(px(2.))
                                .flex_1()
                                .min_w(px(160.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(&item.name)),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(if item.methods.is_empty() {
                                            view::safe_text(&item.id)
                                        } else {
                                            item.methods.join(" · ")
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(state_mark(
                                    if item.connected {
                                        "Connected"
                                    } else {
                                        "Available"
                                    },
                                    if item.connected {
                                        Tone::Success
                                    } else {
                                        Tone::Neutral
                                    },
                                    palette,
                                ))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(format!(
                                            "{} models · {} profiles",
                                            item.model_count, item.profile_count
                                        )),
                                ),
                        ),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::SelectProvider(id.clone())));
                    },
                ));
            }
            section = section.child(list);

            if let Some(selected) = items
                .iter()
                .find(|item| Some(item.id.as_str()) == selected_id.as_deref())
            {
                let mut detail = card(palette)
                    .child(panels::caps("Selected provider", palette))
                    .child(fact_row(
                        "Provider ID",
                        view::safe_text(&selected.id),
                        palette,
                    ))
                    .child(fact_row(
                        "Kind",
                        if selected.built_in {
                            "Built-in"
                        } else {
                            "Custom"
                        }
                        .into(),
                        palette,
                    ))
                    .child(fact_row(
                        "Models",
                        selected.model_count.to_string(),
                        palette,
                    ))
                    .child(fact_row(
                        "Profiles",
                        selected.profile_count.to_string(),
                        palette,
                    ))
                    .child(fact_row(
                        "Auth methods",
                        if selected.methods.is_empty() {
                            "None advertised".into()
                        } else {
                            selected.methods.join(", ")
                        },
                        palette,
                    ));
                detail = detail.child(div().flex().child(action_btn(
                    "management-open-accounts",
                    "Manage accounts",
                    None,
                    false,
                    palette,
                    {
                        let tx = self.sender.clone();
                        move || {
                            let _ = tx.try_send(HostAction::Management(Action::Open(
                                Page::ProviderAccounts,
                            )));
                        }
                    },
                )));
                section = section.child(detail);
            }
        }
        section.child(self.provider_forms(system, window, cx))
    }

    fn render_provider_accounts(
        &mut self,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let search = panels::field_frame(
            div()
                .id(ACCOUNT_SEARCH)
                .role(Role::TextInput)
                .aria_label("Search provider accounts")
                .w_full()
                .min_w_0()
                .child(self.field(
                    ACCOUNT_SEARCH,
                    "Search provider accounts",
                    "",
                    None,
                    window,
                    cx,
                ))
                .into_any_element(),
            palette,
        );
        let query = self.field_text(ACCOUNT_SEARCH);
        let accounts = account_items(system, &query);
        let selected_key = self
            .management_console
            .selected_account
            .as_deref()
            .filter(|key| accounts.iter().any(|row| row.key == *key))
            .or_else(|| accounts.first().map(|row| row.key.as_str()))
            .map(str::to_owned);

        let mut section = column()
            .gap(px(14.))
            .child(note_box(
                "Credentials stay on this machine. Use the provider controls below to activate, rename, refresh OAuth profiles, or remove credentials.",
                palette,
            ))
            .child(search);
        if accounts.is_empty() {
            section = section.child(note_box(
                if system.is_none() {
                    view::unavailable(&self.state.system, "Provider accounts")
                } else {
                    "No provider profiles match the current search.".into()
                },
                palette,
            ));
        } else {
            let mut list = card(palette).gap(px(2.));
            for account in &accounts {
                let active = selected_key.as_deref() == Some(account.key.as_str());
                let tx = self.sender.clone();
                let key = account.key.clone();
                list = list.child(body_row_button(
                    format!("management-account-{}", account.id),
                    active,
                    palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            column()
                                .gap(px(2.))
                                .flex_1()
                                .min_w(px(160.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(&account.label)),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(format!(
                                            "{} · {} · {}",
                                            view::safe_text(&account.provider_name),
                                            view::safe_text(&account.kind),
                                            view::safe_text(&account.status)
                                        )),
                                ),
                        )
                        .child(state_mark(
                            account.default_label,
                            if account.default_label == "Default" {
                                Tone::Accent
                            } else {
                                Tone::Neutral
                            },
                            palette,
                        )),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::SelectAccount(key.clone())));
                    },
                ));
            }
            section = section.child(list);

            if let Some(selected) = accounts
                .iter()
                .find(|row| Some(row.key.as_str()) == selected_key.as_deref())
            {
                let detail = card(palette)
                    .child(panels::caps("Selected account", palette))
                    .child(fact_row(
                        "Provider",
                        view::safe_text(&selected.provider_name),
                        palette,
                    ))
                    .child(fact_row(
                        "Profile ID",
                        view::safe_text(&selected.id),
                        palette,
                    ))
                    .child(fact_row(
                        "Auth kind",
                        view::safe_text(&selected.kind),
                        palette,
                    ))
                    .child(fact_row(
                        "Status",
                        view::safe_text(&selected.status),
                        palette,
                    ))
                    .child(fact_row(
                        "Default",
                        selected.default_label.to_owned(),
                        palette,
                    ))
                    .child(fact_row(
                        "OAuth refresh",
                        if selected.can_refresh {
                            "Supported"
                        } else {
                            "Not applicable"
                        }
                        .into(),
                        palette,
                    ));
                section = section.child(detail);
            }
        }
        section.child(self.provider_forms(system, window, cx))
    }

    fn render_mcp_servers(
        &mut self,
        state: &ui::State,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let search = panels::field_frame(
            div()
                .id(MCP_SEARCH)
                .role(Role::TextInput)
                .aria_label("Search MCP servers, resources, and templates")
                .w_full()
                .min_w_0()
                .child(self.field(
                    MCP_SEARCH,
                    "Search MCP servers, resources, and templates",
                    "",
                    None,
                    window,
                    cx,
                ))
                .into_any_element(),
            palette,
        );
        let query = self.field_text(MCP_SEARCH);
        let items = mcp_items(system, &query);
        let selected_key = self
            .management_console
            .selected_mcp
            .as_deref()
            .filter(|key| items.iter().any(|item| item.key == *key))
            .or_else(|| items.first().map(|item| item.key.as_str()))
            .map(str::to_owned);

        let mut section = column().gap(px(14.)).child(search);
        if let Some(notice) = &state.service_notice {
            section = section.child(note_box(view::safe_text(notice), palette));
        }
        if items.is_empty() {
            section = section.child(note_box(
                if system.is_none() {
                    view::unavailable(&state.system, "MCP servers")
                } else {
                    "No MCP servers, resources, or templates match.".into()
                },
                palette,
            ));
        } else {
            let mut list = card(palette).gap(px(2.));
            for item in &items {
                let active = selected_key.as_deref() == Some(item.key.as_str());
                let tx = self.sender.clone();
                let key = item.key.clone();
                list = list.child(body_row_button(
                    format!("management-mcp-{}", item.key),
                    active,
                    palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            column()
                                .gap(px(2.))
                                .flex_1()
                                .min_w(px(160.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(&item.name)),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(view::safe_text(&item.detail)),
                                ),
                        )
                        .child(state_mark(
                            format!("{} · {}", item.kind, view::safe_text(&item.state)),
                            if item.state == "connected" {
                                Tone::Success
                            } else {
                                Tone::Neutral
                            },
                            palette,
                        )),
                    move || {
                        let _ = tx.try_send(HostAction::Management(Action::SelectMcp(key.clone())));
                    },
                ));
            }
            section = section.child(list);

            if let Some(selected) = items
                .iter()
                .find(|item| Some(item.key.as_str()) == selected_key.as_deref())
            {
                section = section.child(
                    card(palette)
                        .child(panels::caps("Selected MCP entry", palette))
                        .child(fact_row("Kind", selected.kind.to_owned(), palette))
                        .child(fact_row("Name", view::safe_text(&selected.name), palette))
                        .child(fact_row(
                            "Detail",
                            view::safe_text(&selected.detail),
                            palette,
                        ))
                        .child(fact_row("State", view::safe_text(&selected.state), palette)),
                );
            }
        }
        if let Some(system) = system {
            section = section.child(self.mcp_forms(system, window, cx));
        }
        section
    }

    fn render_skills(
        &mut self,
        state: &ui::State,
        revision: Option<u64>,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let search = panels::field_frame(
            div()
                .id(SKILL_SEARCH)
                .role(Role::TextInput)
                .aria_label("Search skills")
                .w_full()
                .min_w_0()
                .child(self.field(SKILL_SEARCH, "Search skills", "", None, window, cx))
                .into_any_element(),
            palette,
        );
        let query = self.field_text(SKILL_SEARCH);
        let filter = self.management_console.skill_filter;
        let (items, conflicts) = skill_items(system, &query, filter);
        let selected_id = self
            .management_console
            .selected_skill
            .as_deref()
            .filter(|id| items.iter().any(|item| item.id == *id))
            .or_else(|| items.first().map(|item| item.id.as_str()))
            .map(str::to_owned);

        let mut filters = div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .p(px(3.))
            .rounded(px(tokens::RADIUS_CONTROL))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome));
        for mode in SkillFilter::ALL {
            let active = mode == filter;
            let label = if mode == SkillFilter::Conflicts {
                format!("Conflicts ({conflicts})")
            } else {
                mode.label().to_owned()
            };
            filters = filters.child(panels::choice(
                self.button(
                    format!("management-skill-filter-{}", mode.label()),
                    label,
                    Some(active),
                    HostAction::Management(Action::SkillFilter(mode)),
                ),
                active,
                palette,
            ));
        }

        let mut section = column().gap(px(14.)).child(search).child(filters);
        if let (Some(rev), Some(view)) = (revision, system) {
            let controls = management::skill_choices(
                view,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
            );
            if !controls.is_empty() {
                let resolve = card(palette)
                    .child(panels::caps("Resolve active skill conflict", palette))
                    .child(note_box(
                        "Choose which conflicting skill stays active in the current Session.",
                        palette,
                    ));
                let mut actions = div().flex().flex_wrap().gap_2();
                for control in controls {
                    if control.enabled {
                        let source = view.source.clone();
                        let label = control.label.clone();
                        let change = control.change.clone();
                        let tx = self.sender.clone();
                        actions = actions.child(action_btn(
                            format!("management-resolve-{label}"),
                            label,
                            None,
                            false,
                            palette,
                            move || {
                                let _ = tx.try_send(HostAction::SystemChange(
                                    rev,
                                    source.clone(),
                                    change.clone(),
                                ));
                            },
                        ));
                    } else {
                        actions = actions.child(disabled_btn(
                            format!("management-resolve-disabled-{}", control.label),
                            &control.label,
                            palette,
                        ));
                    }
                }
                section = section.child(resolve.child(actions));
            }
        }

        if items.is_empty() {
            section = section.child(note_box(
                if system.is_none() {
                    view::unavailable(&state.system, "Skills")
                } else {
                    "No skills match the current filter.".into()
                },
                palette,
            ));
        } else {
            let mut list = card(palette).gap(px(2.));
            for item in &items {
                let active = selected_id.as_deref() == Some(item.id.as_str());
                let tx = self.sender.clone();
                let id = item.id.clone();
                let mut meta = vec![view::safe_text(&item.id)];
                if item.source.is_some() {
                    meta.push(skill_source_label(item.source.as_deref()).to_owned());
                }
                if item.scope.is_some() {
                    meta.push(skill_scope_label(item.scope.as_deref()).to_owned());
                }
                let (badge_label, badge_tone) = skill_activation_badge(item);
                list = list.child(body_row_button(
                    format!("management-skill-{}", item.id),
                    active,
                    palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            column()
                                .gap(px(2.))
                                .flex_1()
                                .min_w(px(160.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(&item.name)),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(meta.join(" · ")),
                                ),
                        )
                        .child(state_mark(badge_label, badge_tone, palette)),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::SelectSkill(id.clone())));
                    },
                ));
            }
            section = section.child(list);

            if let Some(selected) = items
                .iter()
                .find(|item| Some(item.id.as_str()) == selected_id.as_deref())
            {
                let conflicts_text = if selected.conflict_ids.is_empty() {
                    "None reported".into()
                } else {
                    selected
                        .conflict_ids
                        .iter()
                        .map(|id| view::safe_text(id))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                section = section.child(
                    card(palette)
                        .child(panels::caps("Selected skill", palette))
                        .child(fact_row("ID", view::safe_text(&selected.id), palette))
                        .child(fact_row(
                            "Activation",
                            skill_activation_detail(&selected.activation),
                            palette,
                        ))
                        .child(fact_row(
                            "Source",
                            skill_source_label(selected.source.as_deref()).to_owned(),
                            palette,
                        ))
                        .child(fact_row(
                            "Scope",
                            skill_scope_label(selected.scope.as_deref()).to_owned(),
                            palette,
                        ))
                        .child(fact_row(
                            "Invocation",
                            skill_invocation_label(selected.slash, selected.autoinvoke).to_owned(),
                            palette,
                        ))
                        .child(fact_row("Conflicts", conflicts_text, palette))
                        .child(fact_row(
                            "Description",
                            if selected.description.is_empty() {
                                "No description reported.".into()
                            } else {
                                view::safe_text(&selected.description)
                            },
                            palette,
                        )),
                );
            }
        }
        section
    }

    fn render_plugins(
        &mut self,
        state: &ui::State,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let search = panels::field_frame(
            div()
                .id(PLUGIN_SEARCH)
                .role(Role::TextInput)
                .aria_label("Search plugins")
                .w_full()
                .min_w_0()
                .child(self.field(PLUGIN_SEARCH, "Search plugins", "", None, window, cx))
                .into_any_element(),
            palette,
        );
        let query = self.field_text(PLUGIN_SEARCH);
        let inventory = management::PluginInventory::from_view(system);
        let mut section = column()
            .gap(px(14.))
            .child(note_box(management::PLUGINS_NOTE, palette))
            .child(search);

        match &inventory {
            management::PluginInventory::Loaded(entries) => {
                let filtered = filter_plugins(entries, &query);
                let selected_id = self
                    .management_console
                    .selected_plugin
                    .as_deref()
                    .filter(|id| filtered.iter().any(|entry| entry.id == *id))
                    .or_else(|| filtered.first().map(|entry| entry.id))
                    .map(str::to_owned);
                if filtered.is_empty() {
                    section =
                        section.child(note_box("No plugins match the current search.", palette));
                } else {
                    let mut list = card(palette).gap(px(2.));
                    for entry in &filtered {
                        let active = selected_id.as_deref() == Some(entry.id);
                        let tx = self.sender.clone();
                        let owned = entry.id.to_owned();
                        let mut meta = Vec::new();
                        if entry.kind.is_some() {
                            meta.push(plugin_kind_label(entry.kind).to_owned());
                        }
                        if let Some(tools) = &entry.tools {
                            meta.push(match tools.len() {
                                0 => "No supplied tools".into(),
                                1 => "1 tool".into(),
                                count => format!("{count} tools"),
                            });
                        }
                        let subtitle = if meta.is_empty() {
                            "Read-only".into()
                        } else {
                            meta.join(" · ")
                        };
                        let badge = entry
                            .kind
                            .map(|kind| plugin_kind_label(Some(kind)))
                            .unwrap_or("Read-only");
                        list = list.child(body_row_button(
                            format!("management-plugin-{}", entry.id),
                            active,
                            palette,
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .w_full()
                                .child(
                                    column()
                                        .gap(px(2.))
                                        .flex_1()
                                        .min_w(px(160.))
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(palette.ink))
                                                .child(view::safe_text(entry.id)),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(12.))
                                                .text_color(rgb(palette.secondary_ink))
                                                .child(subtitle),
                                        ),
                                )
                                .child(state_mark(badge, Tone::Neutral, palette)),
                            move || {
                                let _ = tx.try_send(HostAction::Management(Action::SelectPlugin(
                                    owned.clone(),
                                )));
                            },
                        ));
                    }
                    section = section.child(list);

                    if let Some(selected) = filtered
                        .iter()
                        .find(|entry| Some(entry.id) == selected_id.as_deref())
                    {
                        let tools_text = match &selected.tools {
                            Some(tools) if tools.is_empty() => "None reported".into(),
                            Some(tools) => tools
                                .iter()
                                .map(|tool| view::safe_text(tool))
                                .collect::<Vec<_>>()
                                .join(", "),
                            None => "Not provided".into(),
                        };
                        section = section.child(
                            card(palette)
                                .scene_probe("management-plugin-detail")
                                .debug_selector(|| "management-plugin-detail".into())
                                .child(panels::caps("Selected plugin", palette))
                                .child(fact_row("ID", view::safe_text(selected.id), palette))
                                .child(fact_row(
                                    "Kind",
                                    plugin_kind_label(selected.kind).to_owned(),
                                    palette,
                                ))
                                .child(fact_row(
                                    "Mode",
                                    "Read-only · configured in ycoding.json".into(),
                                    palette,
                                ))
                                .child(fact_row("Supplied tools", tools_text, palette)),
                        );
                    }
                }
            }
            other => {
                let text = if system.is_none() {
                    view::unavailable(&state.system, "Plugins")
                } else {
                    other.message().unwrap_or("No entries reported.").to_owned()
                };
                section = section.child(note_box(text, palette));
            }
        }
        section
    }

    fn render_dots(
        &self,
        state: &ui::State,
        revision: Option<u64>,
        system: Option<&ui::SystemView>,
        sessions: &[ui::SessionRow],
        palette: ShellPalette,
    ) -> Div {
        let mut section = column()
            .gap(px(14.))
            .child(note_box(management::DOTS_NOTE, palette));
        if let (Some(rev), Some(view)) = (revision, system) {
            let body = management::body_with_remote(
                view,
                management::Tab::Dots,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
                state.system_busy,
                state.remote_pending,
            );
            let mut actions = div().flex().flex_wrap().gap_2();
            for control in body.controls {
                if control.enabled {
                    let source = view.source.clone();
                    let label = control.label.clone();
                    let change = control.change.clone();
                    let tx = self.sender.clone();
                    actions = actions.child(action_btn(
                        format!("management-dots-{label}"),
                        label,
                        None,
                        false,
                        palette,
                        move || {
                            let _ = tx.try_send(HostAction::SystemChange(
                                rev,
                                source.clone(),
                                change.clone(),
                            ));
                        },
                    ));
                } else {
                    actions = actions.child(disabled_btn(
                        format!("management-dots-disabled-{}", control.label),
                        &control.label,
                        palette,
                    ));
                }
            }
            section = section.child(actions);
            if state.system_busy {
                section = section.child(note_box("Applying Dots change…", palette));
            }
            let mut facts = card(palette).child(panels::caps("Dots connection details", palette));
            for (label, value) in management::dots_status_rows(view) {
                facts = facts.child(fact_row(label, view::safe_text(&value), palette));
            }
            section = section.child(facts);
        } else {
            section = section.child(note_box(view::unavailable(&state.system, "Dots"), palette));
        }

        let linked = dots_origin_sessions(sessions);
        let mut threads = card(palette).child(panels::caps("Dots-origin Sessions", palette));
        if linked.is_empty() {
            threads = threads.child(note_box(
                "No loaded Sessions originated from Dots.",
                palette,
            ));
        } else {
            for row in linked {
                let tx = self.sender.clone();
                let id = row.id.clone();
                threads = threads.child(body_row_button(
                    format!("management-dots-session-{}", row.id),
                    false,
                    palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(rgb(palette.ink))
                                .child(view::safe_text(&row.title)),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(if row.running { "running" } else { "idle" }),
                        ),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::OpenSession(id.clone())));
                    },
                ));
            }
        }
        section.child(threads)
    }

    fn render_browser_targets(
        &mut self,
        state: &ui::State,
        revision: Option<u64>,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let mut section = column().gap(px(14.));
        let mut facts = card(palette).child(panels::caps("Browser targets", palette));
        let rows = browser_rows(system, state.interaction.as_ref());
        if rows.is_empty() {
            facts = facts.child(note_box(
                view::unavailable(&state.system, "Browser targets"),
                palette,
            ));
        } else {
            for (label, value) in rows {
                facts = facts.child(fact_row(label, value, palette));
            }
        }
        section = section.child(facts);

        if let (Some(rev), Some(view)) = (revision, system) {
            let body = management::body_with_remote(
                view,
                management::Tab::Browser,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
                state.system_busy,
                state.remote_pending,
            );
            let mut actions = div().flex().flex_wrap().gap_2();
            for control in body.controls {
                if control.enabled
                    && matches!(
                        &control.change,
                        ui::SystemChange::IsolatedBrowserStart { .. }
                    )
                {
                    section = section.child(panels::field_frame(
                        self.field("browser-url", "Isolated browser URL", "", None, window, cx),
                        palette,
                    ));
                }
                if control.enabled {
                    let source = view.source.clone();
                    let label = control.label.clone();
                    let change = control.change.clone();
                    let tx = self.sender.clone();
                    actions = actions.child(action_btn(
                        format!("management-browser-{label}"),
                        label,
                        None,
                        false,
                        palette,
                        move || {
                            let _ = tx.try_send(HostAction::SystemChange(
                                rev,
                                source.clone(),
                                change.clone(),
                            ));
                        },
                    ));
                } else {
                    actions = actions.child(disabled_btn(
                        format!("management-browser-disabled-{}", control.label),
                        &control.label,
                        palette,
                    ));
                }
            }
            section = section.child(actions);
        }

        let mut links = div().flex().flex_wrap().gap_2();
        links = links.child(action_btn(
            "management-open-live-control",
            "Open Live Control",
            None,
            true,
            palette,
            {
                let tx = self.sender.clone();
                move || {
                    let _ = tx.try_send(HostAction::Management(Action::OpenLiveControl));
                }
            },
        ));
        links = links.child(action_btn(
            "management-open-live-settings",
            "Mac setup",
            None,
            false,
            palette,
            {
                let tx = self.sender.clone();
                move || {
                    let _ = tx.try_send(HostAction::SettingsPage(58));
                }
            },
        ));
        section.child(links)
    }

    fn render_machine_manager(
        &self,
        state: &ui::State,
        revision: Option<u64>,
        system: Option<&ui::SystemView>,
        backend_settings: Option<&ui::BackendSettings>,
        palette: ShellPalette,
    ) -> Div {
        let (phase_label, phase_tone, phase_detail) = connection_summary(&state.connection.phase);
        let mut overview = card(palette)
            .child(state_mark(phase_label, phase_tone, palette))
            .child(fact_row(
                "Backend mode",
                match state.settings.mode {
                    Mode::Own => "Own backend",
                    Mode::Shared => "Shared backend",
                }
                .into(),
                palette,
            ))
            .child(fact_row("Connection", phase_detail, palette));
        if let Some(settings) = backend_settings {
            let awake = match &settings.keep_awake {
                Read::Ready(keep) => keep.message.clone().unwrap_or_else(|| keep.state.clone()),
                Read::Loading => "Reading keep-awake status…".into(),
                Read::Failed(error) => view::safe_text(error),
                Read::Unavailable => "Not loaded".into(),
            };
            overview = overview.child(fact_row("Keep awake", awake, palette));
        }

        let mut section = column().gap(px(14.)).child(overview);
        if let (Some(rev), Some(view)) = (revision, system) {
            let body = management::body_with_remote(
                view,
                management::Tab::RemotePairing,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
                state.system_busy,
                state.remote_pending,
            );
            let mut remote_card = card(palette).child(panels::caps("Remote & pairing", palette));
            for (index, notice) in body.notices.iter().enumerate() {
                remote_card = remote_card.child(note_box(
                    format!("{index}: {}", view::safe_text(notice)),
                    palette,
                ));
            }
            remote_card = remote_card.child(fact_row(
                "Remote",
                format_display_fallback(view.sections.get("Remote")),
                palette,
            ));
            let mut actions = div().flex().flex_wrap().gap_2();
            for control in body.controls {
                if control.enabled {
                    let source = view.source.clone();
                    let label = control.label.clone();
                    let id = if matches!(&control.change, ui::SystemChange::RemoteSet(_)) {
                        "management-remote-connection".to_owned()
                    } else {
                        format!("management-remote-{label}")
                    };
                    let change = control.change.clone();
                    let tx = self.sender.clone();
                    actions =
                        actions.child(action_btn(id, label, None, false, palette, move || {
                            let _ = tx.try_send(HostAction::SystemChange(
                                rev,
                                source.clone(),
                                change.clone(),
                            ));
                        }));
                } else {
                    actions = actions.child(disabled_btn(
                        format!("management-remote-disabled-{}", control.label),
                        &control.label,
                        palette,
                    ));
                }
            }
            remote_card = remote_card.child(actions);

            let issued = view::pairing(state, rev, &view.source)
                .filter(|pairing| !self.pairing_suppressed(rev, &view.source, pairing));
            if let Some(pairing) = issued.filter(|pairing| pairing.active_at(management::now_ms()))
            {
                let revealed = self.pairing_revealed(rev, &view.source, pairing);
                let reveal_tx = self.sender.clone();
                let copy_tx = self.sender.clone();
                let source_reveal = view.source.clone();
                let source_copy = view.source.clone();
                let pairing_reveal = pairing.clone();
                let pairing_copy = pairing.clone();
                remote_card = remote_card
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(tokens::RADIUS_CONTROL))
                            .border_1()
                            .border_color(rgb(palette.field_edge))
                            .bg(rgb(palette.recess))
                            .font_family(MONO)
                            .text_size(px(13.))
                            .text_color(rgb(palette.ink))
                            .child(if revealed {
                                view::safe_text(&pairing.secret)
                            } else {
                                "••••••••••••••••".into()
                            }),
                    )
                    .child(fact_row(
                        "Pairing expires",
                        crate::usage::utc_timestamp(pairing.expires_at),
                        palette,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(action_btn(
                                "management-show-pairing",
                                if revealed {
                                    "Hide pairing secret"
                                } else {
                                    "Reveal pairing secret"
                                },
                                Some(revealed),
                                false,
                                palette,
                                move || {
                                    let _ = reveal_tx.try_send(HostAction::Pairing(
                                        rev,
                                        source_reveal.clone(),
                                        pairing_reveal.clone(),
                                        false,
                                    ));
                                },
                            ))
                            .child(action_btn(
                                "management-copy-pairing",
                                "Copy pairing secret",
                                None,
                                false,
                                palette,
                                move || {
                                    let _ = copy_tx.try_send(HostAction::Pairing(
                                        rev,
                                        source_copy.clone(),
                                        pairing_copy.clone(),
                                        true,
                                    ));
                                },
                            )),
                    );
                if let Some(outcome) = self.pairing_copy_feedback(rev, &view.source, pairing) {
                    remote_card = remote_card.child(note_box(outcome.label(), palette));
                }
            }
            section = section.child(remote_card);
        } else {
            section = section.child(note_box(
                view::unavailable(&state.system, "Remote & pairing"),
                palette,
            ));
        }

        section.child(div().flex().child(action_btn(
            "management-open-machine-settings",
            "Open Machine settings",
            None,
            false,
            palette,
            {
                let tx = self.sender.clone();
                move || {
                    let _ = tx.try_send(HostAction::SettingsPage(59));
                }
            },
        )))
    }

    fn render_diagnostics(
        &self,
        state: &ui::State,
        backend_settings: Option<&ui::BackendSettings>,
        palette: ShellPalette,
    ) -> Div {
        let summary = overview_summary(state);
        let stats = div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .child(stat_card(
                "Connection",
                summary.connection_label.to_owned(),
                palette,
            ))
            .child(stat_card(
                "Running",
                summary.sessions_running.to_string(),
                palette,
            ))
            .child(stat_card(
                "Latency samples",
                backend_settings
                    .and_then(|settings| match &settings.samples {
                        Read::Ready(items) => Some(items.len().to_string()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "Not loaded".into()),
                palette,
            ))
            .child(stat_card(
                "Saved permissions",
                backend_settings
                    .and_then(|settings| match &settings.saved_permissions {
                        Read::Ready(items) => Some(items.len().to_string()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "Not loaded".into()),
                palette,
            ));

        let mut section = column().gap(px(14.)).child(stats);
        if let Some(settings) = backend_settings {
            let mut latency_card = card(palette).child(panels::caps("Latency samples", palette));
            match &settings.samples {
                Read::Ready(samples) if samples.is_empty() => {
                    latency_card =
                        latency_card.child(note_box("No latency samples recorded.", palette));
                }
                Read::Ready(samples) => {
                    for sample in samples.iter().rev().take(12) {
                        let duration = sample
                            .duration_ms
                            .map_or_else(|| "No duration".into(), |ms| format!("{:.0} ms", ms));
                        latency_card = latency_card.child(fact_row(
                            &view::safe_text(&sample.kind),
                            duration,
                            palette,
                        ));
                    }
                }
                Read::Failed(error) => {
                    latency_card = latency_card.child(note_box(view::safe_text(error), palette));
                }
                Read::Loading => {
                    latency_card =
                        latency_card.child(note_box("Loading latency samples…", palette));
                }
                Read::Unavailable => {
                    latency_card =
                        latency_card.child(note_box("Latency samples unavailable.", palette));
                }
            }
            section = section.child(latency_card);

            let mut monitor_card =
                card(palette).child(panels::caps("Operational monitoring", palette));
            match &settings.monitoring {
                Read::Ready(lines) if lines.is_empty() => {
                    monitor_card =
                        monitor_card.child(note_box("No operational monitoring lines.", palette));
                }
                Read::Ready(lines) => {
                    for line in lines.iter().take(24) {
                        monitor_card = monitor_card.child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .text_color(rgb(palette.ink))
                                .child(view::safe_text(line)),
                        );
                    }
                }
                Read::Failed(error) => {
                    monitor_card = monitor_card.child(note_box(view::safe_text(error), palette));
                }
                Read::Loading => {
                    monitor_card = monitor_card.child(note_box("Monitoring loading…", palette));
                }
                Read::Unavailable => {
                    monitor_card = monitor_card.child(note_box("Monitoring unavailable.", palette));
                }
            }
            section = section.child(monitor_card);
        } else {
            section = section.child(note_box(
                view::unavailable(&state.backend_settings, "Diagnostics"),
                palette,
            ));
        }
        section
    }

    fn render_updates(&self, state: &ui::State, palette: ShellPalette) -> Div {
        let summary = updates_summary(
            &state.desktop_update,
            &state.connection.phase,
            self.update_relaunch_blocked(),
            self.update_relaunch.attempted(),
        );
        let mut status_card = card(palette)
            .child(state_mark(
                summary.status_label,
                summary.status_tone,
                palette,
            ))
            .child(fact_row(
                "Current version",
                summary.current_version.to_owned(),
                palette,
            ))
            .child(fact_row(
                "Latest version",
                summary
                    .latest_version
                    .clone()
                    .unwrap_or_else(|| "Not checked".into()),
                palette,
            ))
            .child(note_box(view::safe_text(&summary.detail), palette));
        if let Some(blocker) = &summary.blocker {
            status_card = status_card.child(note_box(view::safe_text(blocker), palette));
        }
        if let Some(notes) = &summary.notes {
            status_card = status_card.child(note_box(view::safe_text(notes), palette));
        }

        let mut actions = div().flex().flex_wrap().gap_2();
        if summary.can_check {
            let tx = self.sender.clone();
            actions = actions.child(action_btn(
                "management-check-updates",
                "Check for updates",
                None,
                true,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::Intent(Intent::CheckForUpdates));
                },
            ));
        } else {
            actions = actions.child(disabled_btn(
                "management-check-updates-disabled",
                "Check for updates",
                palette,
            ));
        }
        if summary.can_install
            && let Some(version) = summary.latest_version.clone()
        {
            let tx = self.sender.clone();
            actions = actions.child(action_btn(
                "management-install-update",
                "Install update",
                None,
                true,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::Intent(Intent::InstallDesktopUpdate(
                        version.clone(),
                    )));
                },
            ));
        }
        if summary.can_disconnect {
            let tx = self.sender.clone();
            actions = actions.child(action_btn(
                "management-disconnect-update",
                "Disconnect backend",
                None,
                false,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::Intent(Intent::Disconnect));
                },
            ));
        }
        if summary.can_restart {
            let tx = self.sender.clone();
            actions = actions.child(action_btn(
                "management-restart-update",
                "Restart Desktop",
                None,
                true,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::FinishDesktopUpdate);
                },
            ));
        }
        if summary.has_release_url {
            let tx = self.sender.clone();
            actions = actions.child(action_btn(
                "management-release-notes",
                "Release notes",
                None,
                false,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::Management(Action::OpenReleaseNotes));
                },
            ));
        }
        column().gap(px(14.)).child(status_card.child(actions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        AtRevision, DisplayValue, ModelCatalog, ModelIdentity, ModelItem, ModelSource, SessionPage,
        SessionRow, SystemView,
    };

    fn fields(pairs: Vec<(&str, DisplayValue)>) -> DisplayValue {
        DisplayValue::Fields(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    fn text(value: &str) -> DisplayValue {
        DisplayValue::Text(value.to_owned())
    }

    fn sample_system() -> SystemView {
        let providers = DisplayValue::List(vec![
            fields(vec![
                ("id", text("anthropic")),
                ("name", text("Anthropic")),
                (
                    "methods",
                    DisplayValue::List(vec![fields(vec![
                        ("id", text("oauth")),
                        ("type", text("oauth")),
                        ("label", text("Claude OAuth")),
                    ])]),
                ),
                (
                    "connections",
                    DisplayValue::List(vec![
                        fields(vec![
                            ("type", text("credential")),
                            ("id", text("cred-1")),
                            ("label", text("Work")),
                            ("kind", text("oauth")),
                            ("status", text("connected")),
                            ("active", DisplayValue::Flag(true)),
                        ]),
                        fields(vec![
                            ("type", text("credential")),
                            ("id", text("cred-2")),
                            ("label", text("Key")),
                            ("kind", text("key")),
                            ("status", text("connected")),
                            ("active", DisplayValue::Flag(false)),
                        ]),
                    ]),
                ),
            ]),
            fields(vec![
                ("id", text("openai")),
                ("name", text("OpenAI")),
                ("methods", DisplayValue::List(Vec::new())),
                ("connections", DisplayValue::List(Vec::new())),
            ]),
        ]);
        let mcp = DisplayValue::List(vec![fields(vec![
            ("name", text("docs")),
            ("status", text("connected")),
            ("url", text("https://example.invalid/mcp")),
        ])]);
        let session_skills = DisplayValue::List(vec![
            fields(vec![
                ("id", text("skill-a")),
                ("name", text("Skill A")),
                ("state", text("active")),
                (
                    "conflicts",
                    DisplayValue::List(vec![fields(vec![
                        ("type", text("skill")),
                        ("id", text("skill-b")),
                    ])]),
                ),
            ]),
            fields(vec![
                ("id", text("skill-b")),
                ("name", text("Skill B")),
                ("state", text("active")),
                (
                    "conflicts",
                    DisplayValue::List(vec![fields(vec![
                        ("type", text("skill")),
                        ("id", text("skill-a")),
                    ])]),
                ),
            ]),
        ]);
        let mut sections = BTreeMap::new();
        sections.insert("Providers".to_owned(), providers);
        sections.insert("MCP servers".to_owned(), mcp);
        sections.insert("Session skills".to_owned(), session_skills);
        SystemView {
            source: ModelSource::Session("ses-1".to_owned()),
            sections,
            notices: Vec::new(),
            pairing: None,
            dots_attachment: None,
            dots_consent_binding: None,
        }
    }

    #[test]
    fn management_pages_cover_screens_101_through_111_uniquely() {
        assert_eq!(Page::ALL.len(), 11);
        for (index, page) in Page::ALL.into_iter().enumerate() {
            let expected = 101 + index;
            assert_eq!(page.screen_id(), expected);
            assert_eq!(Page::from_screen(expected), Some(page));
            assert!(!page.label().is_empty());
        }
        assert_eq!(Page::from_screen(100), None);
        assert_eq!(Page::from_screen(112), None);
    }

    #[test]
    fn management_detail_returns_to_its_origin_without_replacing_provider_context() {
        let mut nav = State::default();
        nav.select(Page::Overview);
        nav.drill_into(Page::ProviderRegistry);
        nav.selected_provider = Some("anthropic".into());
        nav.scroll[1].set_offset(gpui::point(px(0.), px(-220.)));
        nav.drill_into(Page::ProviderAccounts);
        assert_eq!(
            nav.open.and_then(Page::tab),
            Some(management::Tab::Providers)
        );
        assert_eq!(nav.back(), Some(Page::ProviderRegistry));
        assert_eq!(
            nav.open.and_then(Page::tab),
            Some(management::Tab::Providers)
        );
        assert_eq!(nav.selected_provider.as_deref(), Some("anthropic"));
        assert_eq!(nav.scroll[1].offset().y, px(-220.));
        assert_eq!(nav.back(), Some(Page::Overview));
        assert_eq!(nav.back(), None);
        nav.drill_into(Page::Skills);
        nav.select(Page::Updates);
        assert_eq!(nav.back(), None);
        assert_eq!(nav.open, Some(Page::Updates));
    }

    #[test]
    fn provider_registry_groups_filters_and_matches_claude_alias() {
        let system = sample_system();
        let catalog = ModelCatalog {
            source: ModelSource::Session("ses-1".to_owned()),
            items: vec![ModelItem {
                identity: ModelIdentity {
                    id: "claude-sonnet".to_owned(),
                    provider_id: "anthropic".to_owned(),
                },
                name: "Claude Sonnet".to_owned(),
                enabled: true,
                context_limit: 200_000,
                variants: Vec::new(),
                profiles: Vec::new(),
                speed: None,
            }],
            current: None,
            default: None,
            running: false,
        };
        let all = provider_items(Some(&system), Some(&catalog), "", ProviderFilter::All);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "anthropic");
        assert!(all[0].connected);
        assert_eq!(all[0].model_count, 1);
        assert_eq!(all[0].profile_count, 2);

        let connected =
            provider_items(Some(&system), Some(&catalog), "", ProviderFilter::Connected);
        assert_eq!(connected.len(), 1);
        assert_eq!(connected[0].id, "anthropic");

        let available =
            provider_items(Some(&system), Some(&catalog), "", ProviderFilter::Available);
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].id, "openai");

        let alias = provider_items(Some(&system), Some(&catalog), "claude", ProviderFilter::All);
        assert_eq!(alias.len(), 1);
        assert_eq!(alias[0].id, "anthropic");
    }

    #[test]
    fn provider_accounts_restrict_refresh_to_oauth_credentials() {
        let system = sample_system();
        let accounts = account_items(Some(&system), "");
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].default_label, "Default");
        assert!(accounts[0].can_refresh);
        assert_eq!(accounts[1].default_label, "Not default");
        assert!(!accounts[1].can_refresh);
    }

    #[test]
    fn mcp_and_skill_filters_reflect_real_sections_and_conflicts() {
        let system = sample_system();
        let mcp = mcp_items(Some(&system), "docs");
        assert_eq!(mcp.len(), 1);
        assert_eq!(mcp[0].state, "connected");

        let (conflicts, count) = skill_items(Some(&system), "", SkillFilter::Conflicts);
        assert_eq!(count, 2);
        assert_eq!(conflicts.len(), 2);
    }

    #[test]
    fn skills_projection_merges_catalog_and_session_activation_without_agents_or_duplicates() {
        let mut system = sample_system();
        system.sections.insert(
            "Agents".to_owned(),
            DisplayValue::List(vec![fields(vec![
                ("name", text("build")),
                ("description", text("Default agent")),
            ])]),
        );
        system.sections.insert(
            "Skills".to_owned(),
            DisplayValue::List(vec![
                fields(vec![
                    ("id", text("skill-a")),
                    ("name", text("Skill A")),
                    ("description", text("Checks build rules")),
                    ("source", text("project")),
                    ("scope", text("project")),
                    ("slash", DisplayValue::Flag(true)),
                    ("autoinvoke", DisplayValue::Flag(true)),
                ]),
                fields(vec![
                    ("id", text("skill-c")),
                    ("name", text("Skill C")),
                    ("description", text("Built-in helper")),
                    ("source", text("builtin")),
                    ("scope", text("global")),
                    ("autoinvoke", DisplayValue::Flag(false)),
                ]),
            ]),
        );

        let (all, conflicts) = skill_items(Some(&system), "", SkillFilter::All);
        assert_eq!(conflicts, 2);
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|item| item.id != "build"));
        assert_eq!(all[0].id, "skill-a");
        assert_eq!(all[0].source.as_deref(), Some("project"));
        assert_eq!(all[0].scope.as_deref(), Some("project"));
        assert_eq!(all[0].slash, Some(true));
        assert_eq!(all[0].autoinvoke, Some(true));
        assert!(matches!(all[0].activation, SkillActivation::Active { .. }));
        assert!(all[0].conflict);
        assert_eq!(all[0].conflict_ids, vec!["skill-b"]);

        assert_eq!(all[1].id, "skill-c");
        assert_eq!(all[1].source.as_deref(), Some("builtin"));
        assert_eq!(all[1].scope.as_deref(), Some("global"));
        assert_eq!(all[1].activation, SkillActivation::Available);
        assert!(!all[1].conflict);

        let (active_only, _) = skill_items(Some(&system), "", SkillFilter::Active);
        assert_eq!(active_only.len(), 2);
        assert!(active_only.iter().all(|item| item.id != "skill-c"));

        let (by_source, _) = skill_items(Some(&system), "built-in", SkillFilter::All);
        assert_eq!(by_source.len(), 1);
        assert_eq!(by_source[0].id, "skill-c");

        let (by_project, _) = skill_items(Some(&system), "project", SkillFilter::All);
        assert_eq!(by_project.len(), 1);
        assert_eq!(by_project[0].id, "skill-a");
    }

    #[test]
    fn plugins_search_matches_id_kind_and_supplied_tools() {
        let mut system = sample_system();
        system.sections.insert(
            "Plugins".to_owned(),
            DisplayValue::List(vec![
                fields(vec![
                    ("id", text("core-shell")),
                    ("kind", text("builtin")),
                    (
                        "tools",
                        DisplayValue::List(vec![text("shell"), text("read_file")]),
                    ),
                ]),
                fields(vec![
                    ("id", text("docs-ext")),
                    ("kind", text("extension")),
                    ("tools", DisplayValue::List(vec![text("docs.search")])),
                ]),
            ]),
        );

        let management::PluginInventory::Loaded(entries) =
            management::PluginInventory::from_view(Some(&system))
        else {
            panic!("expected loaded plugin inventory");
        };
        assert_eq!(filter_plugins(&entries, "").len(), 2);
        assert_eq!(filter_plugins(&entries, "built-in").len(), 1);
        assert_eq!(filter_plugins(&entries, "built-in")[0].id, "core-shell");
        assert_eq!(filter_plugins(&entries, "docs.search").len(), 1);
        assert_eq!(filter_plugins(&entries, "docs.search")[0].id, "docs-ext");
        assert_eq!(filter_plugins(&entries, "extension").len(), 1);
        assert_eq!(filter_plugins(&entries, "extension")[0].id, "docs-ext");
        assert!(filter_plugins(&entries, "missing-tool").is_empty());
    }

    #[test]
    fn overview_and_dots_filters_do_not_fabricate_counts() {
        let mut state = ui::State::default();
        let offline = overview_summary(&state);
        assert_eq!(offline.connection_label, "Not connected");
        assert_eq!(offline.models_total, None);

        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "0.4.0".to_owned(),
            pid: 42,
        };
        let row = |id: &str, origin: Option<&str>, running: bool| SessionRow {
            id: id.to_owned(),
            title: id.to_owned(),
            directory: None,
            parent_id: None,
            origin: origin.map(str::to_owned),
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting: false,
        };
        state.sessions = Read::Ready(AtRevision {
            revision: 7,
            value: SessionPage {
                items: vec![
                    row("a", Some("dots"), true),
                    row("b", Some("dots-executor"), false),
                    row("c", None, false),
                ],
                next: None,
            },
        });
        let online = overview_summary(&state);
        assert_eq!(online.sessions_total, 3);
        assert_eq!(online.sessions_running, 1);
        let items = view::visible(&state.sessions, Some(7))
            .unwrap()
            .items
            .as_slice();
        assert_eq!(dots_origin_sessions(items).len(), 2);
    }

    #[test]
    fn updates_summary_tracks_not_checked_and_available_states() {
        let idle = updates_summary(
            &ui::DesktopUpdates::default(),
            &ui::ConnectionPhase::Idle,
            false,
            false,
        );
        assert_eq!(idle.status_label, "Not checked");
        assert!(idle.can_check);
        assert!(!idle.can_install);

        let updates = ui::DesktopUpdates {
            latest: Some(ui::DesktopUpdate {
                version: "0.5.0".to_owned(),
                available: true,
                release_url: "https://example.invalid/release".to_owned(),
                notes: "Release notes".to_owned(),
                desktop_artifacts_listed: true,
            }),
            ..ui::DesktopUpdates::default()
        };
        let ready = updates_summary(&updates, &ui::ConnectionPhase::Idle, false, false);
        assert_eq!(ready.status_label, "Update available");
        assert!(ready.has_release_url);
    }
}
