use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{
    App, Context, Div, FontWeight, Role, ScrollHandle, Stateful, Window, canvas as drawing, div,
    prelude::*, px, rgb,
};

use super::{
    Action as HostAction, Desktop, Root, access, column, gpui_view, icons, live_control,
    management, panels, screen_index,
    services::Form,
    settings_pages::{self, pref_toggle_button},
    shell, ui, view,
};
use crate::gpui_host::atelier::empty::paint_mountains;
use crate::gpui_view::SceneProbe;
use crate::presentation::{ShellPalette, tokens};
use crate::ui::{CredentialAction, DisplayValue, Intent, McpAction, Mode, Read};

const MONO: &str = crate::fonts::MONO_FAMILY;
const RAIL_BREAKPOINT: f32 = 760.;
const DIAGNOSTICS_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);
const STALE_AFTER_MS: u64 = 15_000;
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

    pub(super) fn icon(self) -> icons::Icon {
        match self {
            Self::Overview => icons::Icon::Inspector,
            Self::ProviderRegistry => icons::Icon::CloudOff,
            Self::ProviderAccounts => icons::Icon::People,
            Self::McpServers | Self::Plugins => icons::Icon::Cube,
            Self::Skills => icons::Icon::Layers,
            Self::Dots => icons::Icon::MessagesSquare,
            Self::BrowserTargets => icons::Icon::Globe,
            Self::MachineManager => icons::Icon::Monitor,
            Self::RuntimeDiagnostics => icons::Icon::Activity,
            Self::Updates => icons::Icon::Download,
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
}

const MANAGE: [Page; 9] = [
    Page::ProviderRegistry,
    Page::McpServers,
    Page::Skills,
    Page::Plugins,
    Page::Dots,
    Page::BrowserTargets,
    Page::MachineManager,
    Page::RuntimeDiagnostics,
    Page::Updates,
];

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
    ConnectAccount,
    SelectMcp(String),
    SkillFilter(SkillFilter),
    SelectSkill(String),
    SelectPlugin(String),
    OpenSession(String),
    OpenReleaseNotes,
    OpenLiveControl,
    OpenIntegrations,
    DiagnosticPreferences,
    More,
    ShowMore,
    ToggleResources,
    SelectBrowser(&'static str),
}

#[derive(Default)]
pub(super) struct State {
    poll: Option<gpui::Task<()>>,
    origins: Vec<Page>,
    pub(super) open: Option<Page>,
    pub(super) more: bool,
    pub(super) provider_filter: ProviderFilter,
    pub(super) selected_provider: Option<String>,
    pub(super) selected_account: Option<String>,
    connecting: bool,
    pub(super) selected_mcp: Option<String>,
    pub(super) skill_filter: SkillFilter,
    pub(super) selected_skill: Option<String>,
    pub(super) selected_plugin: Option<String>,
    resources_open: bool,
    selected_browser: Option<&'static str>,
    pub(super) rail: ScrollHandle,
    pub(super) rail_page: Option<usize>,
    scroll: [ScrollHandle; Page::ALL.len()],
}

impl State {
    pub(super) fn reads_diagnostics(&self) -> bool {
        self.open == Some(Page::RuntimeDiagnostics)
    }

    fn select(&mut self, page: Page) {
        self.connecting = false;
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
    status: String,
    tone: Tone,
    machine: String,
    runtime: String,
    cause: Option<String>,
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
    row_id: String,
    provider_id: String,
    provider_name: String,
    id: String,
    label: String,
    kind: String,
    status: String,
    default_label: &'static str,
    can_refresh: bool,
    credential: bool,
    can_set_default: bool,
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

fn remote_host(settings: &ui::Settings) -> Option<String> {
    if settings.mode == Mode::Own {
        return None;
    }
    let endpoint = url::Url::parse(settings.shared_endpoint.as_deref()?).ok()?;
    let host = endpoint.host_str()?;
    (!matches!(host, "localhost" | "127.0.0.1" | "[::1]")).then(|| host.to_owned())
}

fn local_host_name() -> String {
    let mut buffer = [0u8; 256];
    let named = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
    let name = named
        .then(|| std::ffi::CStr::from_bytes_until_nul(&buffer).ok())
        .flatten()
        .and_then(|name| name.to_str().ok())
        .unwrap_or_default();
    let name = name.strip_suffix(".local").unwrap_or(name);
    if name.is_empty() {
        "This Mac".into()
    } else {
        view::safe_text(name)
    }
}

fn overview_summary(
    state: &ui::State,
    system: Option<&ui::SystemView>,
    local_host: &str,
) -> OverviewSummary {
    let (label, tone, _) = connection_summary(&state.connection.phase);
    let remote = remote_host(&state.settings);
    let place = if remote.is_some() { "Remote" } else { "Local" };
    let mut runtime = match state.settings.mode {
        Mode::Own => "Managed local runtime",
        Mode::Shared => "Shared runtime",
    }
    .to_owned();
    if matches!(state.connection.phase, ui::ConnectionPhase::Ready { .. }) {
        let measured = system.and_then(|view| view.sections.get(management::SERVER_ROUND_TRIP));
        let latency = match measured {
            Some(DisplayValue::Text(latency)) => latency,
            _ => "latency not measured",
        };
        runtime = format!("{runtime} · {latency}");
    }
    let cause = match &state.connection.phase {
        ui::ConnectionPhase::Failed(cause) => Some(cause.clone()),
        _ => state.connection.cause.clone(),
    };
    OverviewSummary {
        status: format!("{label} · {place}"),
        tone,
        machine: remote.unwrap_or_else(|| local_host.to_owned()),
        runtime,
        cause,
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

fn account_line(account: &AccountSummary) -> String {
    let state = if account.default_label == "Default" {
        "Active profile"
    } else {
        account.status.as_str()
    };
    format!("{state} · {}", account.provider_name)
}

fn account_items(system: Option<&ui::SystemView>, query: &str) -> Vec<AccountSummary> {
    let Some(view) = system else {
        return Vec::new();
    };
    let term = query.trim().to_lowercase();
    let mut uses = std::collections::HashMap::<&str, usize>::new();
    for provider in management::rows(view.sections.get("Providers")) {
        for connection in management::rows(management::property(provider, "connections")) {
            if let Some(id) = management::text(connection, "id") {
                *uses.entry(id).or_default() += 1;
            }
        }
    }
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
                row_id: if uses.get(id).is_some_and(|count| *count > 1) {
                    format!("{provider_id}:{id}")
                } else {
                    id.to_owned()
                },
                provider_id: provider_id.to_owned(),
                provider_name: provider_name.to_owned(),
                id: id.to_owned(),
                label: label.to_owned(),
                kind: kind.to_owned(),
                status: status.to_owned(),
                default_label,
                can_refresh,
                credential: management::text(connection, "type") == Some("credential"),
                can_set_default: management::CredentialDefault::from_row(connection)
                    .can_set_default(),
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
    let mut seen = std::collections::HashMap::<String, usize>::new();
    let mut unique = |key: String| {
        let count = seen.entry(key.clone()).or_default();
        *count += 1;
        if *count == 1 {
            key
        } else {
            format!("{key}#{count}")
        }
    };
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
        let key = unique(format!("server:{name}"));
        if term.is_empty() || haystack.contains(&term) {
            items.push(McpSummary {
                key,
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
            let key = unique(format!("{kind}:{name}:{detail}"));
            if term.is_empty() || haystack.contains(&term) {
                items.push(McpSummary {
                    key,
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

fn dots_switch(controls: &[management::Control]) -> (bool, Option<ui::SystemChange>) {
    let on = controls.iter().any(|control| {
        matches!(
            control.change,
            ui::SystemChange::DotsAccess(ui::DotsAccess::Revoke { .. })
        )
    });
    let change = controls
        .iter()
        .find(|control| {
            control.enabled
                && matches!(
                    (&control.change, on),
                    (
                        ui::SystemChange::DotsAccess(ui::DotsAccess::Revoke { .. }),
                        true
                    ) | (
                        ui::SystemChange::DotsAccess(ui::DotsAccess::Allow { .. }),
                        false
                    )
                )
        })
        .map(|control| control.change.clone());
    (on, change)
}

fn reading_time(at: u64, now: u64, connected: bool) -> String {
    let stale = if !connected || now.saturating_sub(at) > STALE_AFTER_MS {
        " \u{b7} stale"
    } else {
        ""
    };
    format!("read {}{stale}", crate::usage::utc_timestamp(at))
}

fn route_label(route: &ui::RunningRoute) -> String {
    let (Some(provider), Some(model)) = (&route.provider, &route.model) else {
        return match route.source {
            ui::RouteSource::NoDefault => "no default model set",
            ui::RouteSource::DefaultFailed => "default model failed to load",
            _ => "model failed to load",
        }
        .to_owned();
    };
    let mut label = format!("{provider}/{model}");
    for value in [&route.effort, &route.profile].into_iter().flatten() {
        label.push_str(" \u{b7} ");
        label.push_str(value);
    }
    if route.source == ui::RouteSource::Default {
        label.push_str(" \u{b7} default");
    }
    view::safe_text(&label)
}

fn diagnostics_rows(state: &ui::State, now: u64) -> Vec<(String, String)> {
    let connected = matches!(state.connection.phase, ui::ConnectionPhase::Ready { .. });
    let mut rows = vec![(
        "Monitoring reading".to_owned(),
        state.monitoring_read_at.map_or_else(
            || "not reported".to_owned(),
            |at| reading_time(at, now, connected),
        ),
    )];
    let count = |value: Option<usize>| {
        value.map_or_else(|| "not reported".to_owned(), |count| count.to_string())
    };
    match &state.workload {
        None => rows.push(("Active workload".to_owned(), "not read yet".to_owned())),
        Some(workload) => {
            rows.push((
                "Active workload".to_owned(),
                format!(
                    "{} running \u{b7} {} waiting \u{b7} {}",
                    count(workload.running),
                    count(workload.waiting),
                    reading_time(workload.read_at, now, connected)
                ),
            ));
            rows.extend(
                workload
                    .routes
                    .iter()
                    .map(|route| (view::safe_text(&route.title), route_label(route))),
            );
            let more = workload
                .running
                .unwrap_or_default()
                .saturating_sub(workload.routes.len());
            if more > 0 {
                rows.push((
                    format!("{more} more running Sessions"),
                    "in Sessions".to_owned(),
                ));
            }
            if let Some(open) = workload.open {
                rows.push((
                    "This Session".to_owned(),
                    format!(
                        "{} shells running \u{b7} {} subagents",
                        open.shells, open.subagents
                    ),
                ));
            }
        }
    }
    rows.push((
        "This app".to_owned(),
        if connected {
            "connected to the runtime"
        } else {
            "reconnecting"
        }
        .to_owned(),
    ));
    rows
}

fn round_trip_label(round_trip_ms: Option<u64>) -> String {
    round_trip_ms.map_or_else(|| "Not measured".into(), |ms| format!("{ms} ms"))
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

fn mcp_empty_note(query: &str) -> &'static str {
    if query.trim().is_empty() {
        "No MCP servers, resources, or templates are reported for this folder."
    } else {
        "No MCP servers, resources, or templates match."
    }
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

fn v3_row(icon: icons::Icon, title: String, detail: String, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .child(icons::icon(icon, 18., palette.accent_graphic))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .child(div().text_color(rgb(palette.ink)).child(title))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(detail),
                ),
        )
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

fn transport_label(mode: Option<Mode>) -> String {
    let backend = match mode {
        Some(Mode::Own) => "Own backend",
        Some(Mode::Shared) => "Shared backend",
        None => return "Not connected".into(),
    };
    format!("{backend} · WebTransport (QUIC)")
}

fn format_display_fallback(value: Option<&DisplayValue>) -> String {
    value.map_or_else(|| "No value".into(), view::display)
}

fn shows_connected_machine_row(identity: &access::Identity) -> bool {
    !matches!(identity, access::Identity::SignedIn)
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ProviderConnection {
    Value,
    Disconnect(String),
    Connect,
}

fn provider_connection(
    system: Option<&ui::SystemView>,
    provider: &ProviderSummary,
) -> ProviderConnection {
    let connections = system
        .into_iter()
        .flat_map(|view| management::rows(view.sections.get("Providers")))
        .filter(|row| management::text(row, "id") == Some(provider.id.as_str()))
        .flat_map(|row| management::rows(management::property(row, "connections")))
        .collect::<Vec<_>>();
    match connections.as_slice() {
        [only] if provider.connected && management::text(only, "type") == Some("credential") => {
            management::text(only, "id").map_or(ProviderConnection::Value, |id| {
                ProviderConnection::Disconnect(id.to_owned())
            })
        }
        [] if !provider.connected && !provider.methods.is_empty() => ProviderConnection::Connect,
        _ => ProviderConnection::Value,
    }
}

fn secondary_account_actions(account: &AccountSummary) -> Vec<(&'static str, CredentialAction)> {
    [
        (
            "Set default",
            CredentialAction::Activate,
            account.can_set_default,
        ),
        (
            "Refresh credential",
            CredentialAction::Refresh,
            account.can_refresh,
        ),
    ]
    .into_iter()
    .filter(|(_, _, allowed)| account.credential && *allowed)
    .map(|(name, action, _)| (name, action))
    .collect()
}

fn mcp_catalog(system: Option<&ui::SystemView>, server: &str) -> (Vec<String>, Vec<String>) {
    let names = |section: &str| {
        system
            .into_iter()
            .flat_map(|view| management::rows(view.sections.get(section)))
            .filter(|row| management::text(row, "server") == Some(server))
            .filter_map(|row| management::text(row, "name"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    (names("MCP resources"), names("MCP templates"))
}

fn mcp_servers(system: Option<&ui::SystemView>, query: &str) -> Vec<McpSummary> {
    let term = query.trim().to_lowercase();
    let matched = mcp_items(system, query)
        .into_iter()
        .map(|item| item.key)
        .collect::<BTreeSet<_>>();
    mcp_items(system, "")
        .into_iter()
        .filter(|item| item.kind == "Server")
        .filter(|item| {
            let (resources, templates) = mcp_catalog(system, &item.name);
            matched.contains(&item.key)
                || resources
                    .iter()
                    .chain(&templates)
                    .any(|name| name.to_lowercase().contains(&term))
        })
        .collect()
}

fn mcp_summary_line(system: Option<&ui::SystemView>, server: &McpSummary) -> String {
    let (resources, templates) = mcp_catalog(system, &server.name);
    if resources.is_empty() && templates.is_empty() {
        return server.detail.clone();
    }
    let count =
        |count: usize, noun: &str| format!("{count} {noun}{}", if count == 1 { "" } else { "s" });
    format!(
        "{} \u{b7} {}",
        count(resources.len(), "resource"),
        count(templates.len(), "template")
    )
}

fn mcp_switch_action(connected: bool) -> McpAction {
    if connected {
        McpAction::Disconnect
    } else {
        McpAction::Connect
    }
}

fn report_section<'a>(system: Option<&'a ui::SystemView>, name: &str) -> Option<&'a DisplayValue> {
    system.and_then(|view| view.sections.get(name))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BrowserTarget {
    key: &'static str,
    name: &'static str,
    summary: String,
    active: bool,
    tabs: Vec<(String, String, bool)>,
}

fn browser_targets(system: Option<&ui::SystemView>, query: &str) -> Vec<BrowserTarget> {
    let section = |name| report_section(system, name);
    let tabs = |name: &'static str, browser: &str| {
        management::rows(section(name))
            .iter()
            .map(|tab| {
                let title = management::text(tab, "title").unwrap_or("Untitled tab");
                let status = management::text(tab, "status");
                let state = match status {
                    Some("shared") => "Shared tab",
                    Some("paused") => "Paused tab",
                    Some("unavailable") => "Unavailable tab",
                    _ => "State not reported",
                };
                (
                    title.to_owned(),
                    format!("{browser} \u{b7} {state}"),
                    status == Some("unavailable"),
                )
            })
            .collect::<Vec<_>>()
    };
    let chrome_tabs = tabs("Paired browser tabs", "Chrome");
    let isolated_tabs = tabs("Isolated browser tabs", "Isolated");
    let paired = section("Paired browser");
    let connected =
        paired.and_then(|status| management::text(status, "state")) == Some("connected");
    let chrome = match paired.and_then(|status| management::text(status, "state")) {
        Some("connected") => format!(
            "Paired \u{b7} {} tab{}",
            chrome_tabs.len(),
            if chrome_tabs.len() == 1 { "" } else { "s" }
        ),
        Some("paused") => "Paired \u{b7} paused".into(),
        Some("pairing") => "Pairing".into(),
        Some("unavailable") => "Cannot be reached".into(),
        _ => "State not reported".into(),
    };
    let isolated_state =
        section("Isolated browser").and_then(|status| management::text(status, "state"));
    let term = query.trim().to_lowercase();
    [
        BrowserTarget {
            key: "chrome",
            name: "Chrome",
            summary: chrome,
            active: connected,
            tabs: chrome_tabs,
        },
        BrowserTarget {
            key: "new-tab",
            name: "New tab",
            summary: "Open in paired browser".into(),
            active: false,
            tabs: Vec::new(),
        },
        BrowserTarget {
            key: "isolated",
            name: "Isolated browser",
            summary: "Separate browsing data".into(),
            active: matches!(isolated_state, Some("running" | "paused" | "starting")),
            tabs: isolated_tabs,
        },
    ]
    .into_iter()
    .filter(|target| {
        term.is_empty()
            || target.name.to_lowercase().contains(&term)
            || target
                .tabs
                .iter()
                .any(|(title, _, _)| title.to_lowercase().contains(&term))
    })
    .collect()
}

fn browser_control_target(change: &ui::SystemChange) -> Option<&'static str> {
    match change {
        ui::SystemChange::BrowserStart | ui::SystemChange::BrowserForget => Some("chrome"),
        ui::SystemChange::IsolatedBrowserStart { .. }
        | ui::SystemChange::IsolatedBrowserStop
        | ui::SystemChange::IsolatedBrowserControl(_) => Some("isolated"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SkillConflictCard {
    title: String,
    sources: [String; 2],
    instructions: [String; 2],
    choices: Vec<(String, management::Control)>,
}

fn skill_field<'a>(
    view: &'a ui::SystemView,
    section: &str,
    id: &str,
    key: &str,
) -> Option<&'a str> {
    management::rows(view.sections.get(section))
        .iter()
        .find(|row| management::text(row, "id") == Some(id))
        .and_then(|row| management::text(row, key))
}

fn skill_conflict_cards_of(
    view: &ui::SystemView,
    controls: &[management::Control],
) -> Vec<SkillConflictCard> {
    let field = |id: &str, key: &str| {
        skill_field(view, "Session skills", id, key)
            .or_else(|| skill_field(view, "Skills", id, key))
            .map(str::to_owned)
    };
    let mut seen = BTreeSet::new();
    let mut cards = Vec::new();
    for control in controls {
        let ui::SystemChange::ResolveSkillConflict { winner, loser } = &control.change else {
            continue;
        };
        let (first, second) = if winner < loser {
            (winner, loser)
        } else {
            (loser, winner)
        };
        if !seen.insert((first.clone(), second.clone())) {
            continue;
        }
        let name = |id: &str| field(id, "name").unwrap_or_else(|| id.to_owned());
        let source = |id: &str| {
            field(id, "location").unwrap_or_else(|| {
                format!(
                    "{id} \u{b7} {} \u{b7} {}",
                    skill_source_label(field(id, "source").as_deref()),
                    skill_scope_label(field(id, "scope").as_deref())
                )
            })
        };
        let scopes = (field(first, "scope"), field(second, "scope"));
        let by_scope = matches!(
            (scopes.0.as_deref(), scopes.1.as_deref()),
            (Some("project"), Some("global")) | (Some("global"), Some("project"))
        );
        let label = |id: &str| {
            if by_scope {
                if field(id, "scope").as_deref() == Some("project") {
                    "Project skill".to_owned()
                } else {
                    "Personal skill".to_owned()
                }
            } else {
                format!("Keep {id}")
            }
        };
        let mut choices = controls
            .iter()
            .filter_map(|control| match &control.change {
                ui::SystemChange::ResolveSkillConflict { winner, loser }
                    if (winner == first && loser == second)
                        || (winner == second && loser == first) =>
                {
                    Some((label(winner), control.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        choices.sort_by_key(|(label, _)| label != "Project skill");
        cards.push(SkillConflictCard {
            title: if name(first) == name(second) {
                format!("Choose the {} skill", name(first))
            } else {
                format!("Choose between {} and {}", name(first), name(second))
            },
            sources: [source(first), source(second)],
            instructions: [first, second].map(|id| {
                field(id, "content")
                    .filter(|content| !content.trim().is_empty())
                    .unwrap_or_else(|| "Instructions not reported.".into())
            }),
            choices,
        });
    }
    cards
}

impl Desktop {
    fn management_button(
        &self,
        id: String,
        label: &str,
        action: Option<HostAction>,
        fill: Option<u32>,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        let Some(action) = action else {
            return disabled_btn(id, label, palette);
        };
        let tx = self.sender.clone();
        settings_pages::pref_option_button(
            gpui_view::action_button(
                id,
                label.to_owned(),
                label.to_owned(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(action.clone());
                }),
            ),
            palette,
        )
        .when_some(fill, |button, fill| {
            button
                .bg(rgb(fill))
                .border_color(rgb(fill))
                .text_color(rgb(palette.on_accent))
        })
    }

    fn switch_row(
        &self,
        id: String,
        label: &'static str,
        on: bool,
        enabled: bool,
        action: HostAction,
        palette: ShellPalette,
    ) -> Div {
        let tx = self.sender.clone();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(div().text_color(rgb(palette.ink)).child(label))
            .child(settings_pages::pref_toggle_button(
                id,
                label.to_owned(),
                on,
                enabled,
                palette,
                Rc::new(move || {
                    let _ = tx.try_send(action.clone());
                }),
            ))
    }

    fn connected_switch_row(
        &self,
        id: String,
        on: bool,
        enabled: bool,
        action: HostAction,
        palette: ShellPalette,
    ) -> Div {
        self.switch_row(id, "Connected", on, enabled, action, palette)
    }

    fn provider_connected_row(
        &self,
        system: Option<&ui::SystemView>,
        provider: &ProviderSummary,
        palette: ShellPalette,
    ) -> Div {
        let enabled = !self.state.system_busy && !self.state.service_review_required;
        match provider_connection(system, provider) {
            ProviderConnection::Value => fact_row(
                "Connected",
                if provider.connected { "Yes" } else { "No" }.into(),
                palette,
            ),
            ProviderConnection::Disconnect(id) => self.connected_switch_row(
                "management-provider-connected".into(),
                true,
                enabled,
                HostAction::ServiceForm(Form::Credential(id, CredentialAction::Remove)),
                palette,
            ),
            ProviderConnection::Connect => {
                let tx = self.sender.clone();
                let id = provider.id.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(div().text_color(rgb(palette.ink)).child("Connected"))
                    .child(settings_pages::pref_toggle_button(
                        "management-provider-connected".into(),
                        "Connected".into(),
                        false,
                        enabled,
                        palette,
                        Rc::new(move || {
                            let _ =
                                tx.try_send(HostAction::ServiceForm(Form::Provider(id.clone())));
                            let _ = tx.try_send(HostAction::Management(Action::ShowMore));
                        }),
                    ))
            }
        }
    }

    pub(super) fn skill_conflict_cards(
        &self,
        revision: u64,
        view: &ui::SystemView,
        controls: &[management::Control],
        palette: ShellPalette,
    ) -> Div {
        let mut section = column().gap(px(14.));
        for conflict in skill_conflict_cards_of(view, controls) {
            let mut sources = column().gap(px(6.));
            for (source, instructions) in conflict.sources.iter().zip(&conflict.instructions) {
                sources = sources.child(panels::skill_comparison(source, instructions, palette));
            }
            let mut actions = div().flex().flex_wrap().gap_2();
            for (index, (label, control)) in conflict.choices.iter().enumerate() {
                let action = control.enabled.then(|| {
                    HostAction::SystemChange(revision, view.source.clone(), control.change.clone())
                });
                actions = actions.child(self.management_button(
                    control.label.clone(),
                    label,
                    action,
                    (index == 0).then_some(palette.accent_solid),
                    palette,
                ));
            }
            section = section.child(
                card(palette)
                    .child(
                        div()
                            .text_color(rgb(palette.secondary_ink))
                            .child("Two active skills conflict."),
                    )
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&conflict.title)),
                    )
                    .child(sources)
                    .child(actions),
            );
        }
        let requests = self.sender.clone();
        let history = self.sender.clone();
        section.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(action_btn(
                    "management-conflict-requests",
                    "All requests",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = requests.try_send(HostAction::OpenScreen(88));
                    },
                ))
                .child(action_btn(
                    "management-conflict-history",
                    "Decision history",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = history.try_send(HostAction::OpenScreen(94));
                    },
                )),
        )
    }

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

    fn read_workload(&mut self) {
        if let Some(revision) = self.state.connection.revision() {
            self.write(Intent::ReadWorkload {
                revision,
                session: self.state.chat.selected_session.clone(),
            });
        }
    }

    fn poll_diagnostics(&mut self, cx: &mut Context<Root>) {
        self.read_workload();
        self.management_console.poll = Some(cx.spawn(async move |root, cx| {
            loop {
                cx.background_executor().timer(DIAGNOSTICS_REFRESH).await;
                let open = root.update(cx, |root, cx| {
                    root.0
                        .as_mut()
                        .is_some_and(|desktop| desktop.diagnostics_tick(cx))
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn diagnostics_tick(&mut self, cx: &mut Context<Root>) -> bool {
        if !self.management_console.reads_diagnostics() {
            return false;
        }
        self.read_workload();
        self.sync_backend_settings(true);
        cx.notify();
        true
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
            self.poll_diagnostics(cx);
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
                self.management_console.more = false;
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
            Action::More => self.management_console.more = !self.management_console.more,
            Action::ShowMore => self.management_console.more = true,
            Action::ToggleResources => {
                self.management_console.resources_open = !self.management_console.resources_open;
            }
            Action::SelectBrowser(key) => self.management_console.selected_browser = Some(key),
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
            Action::SelectProvider(id) => {
                self.handle_service_form(Form::Provider(id), window, cx);
            }
            Action::SelectAccount(key) => self.management_console.selected_account = Some(key),
            Action::ConnectAccount => {
                self.management_console.connecting = !self.management_console.connecting;
            }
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
            Action::OpenIntegrations => {
                self.close_management(window, cx);
                self.open_settings_page(60, window, cx);
            }
            Action::DiagnosticPreferences => {
                self.close_management(window, cx);
                self.open_settings_page(62, window, cx);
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
        if wide {
            shell_el = shell_el.children(self.pages_rail(page.screen_id(), window, cx, palette));
        } else if self.settings_list_open {
            return shell_el.child(self.settings_navigation(window, cx, palette));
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
                    .child(screen_index::v3_head("Management", page.label(), palette))
                    .child(self.icon_button(
                        "management-more",
                        "More",
                        icons::Icon::Command,
                        palette,
                        HostAction::Management(Action::More),
                    )),
            )
            .when(self.management_console.more, |body| {
                body.child(header_actions.justify_end())
            });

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
            Page::Overview => self.render_overview(
                &state,
                system,
                f32::from(window.viewport_size().width),
                palette,
            ),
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
                let compact = f32::from(window.viewport_size().width) <= RAIL_BREAKPOINT;
                let devices = self.account_devices(true, compact, window, cx, palette);
                let identity = self.account_identity();
                column()
                    .gap(px(14.))
                    .child(devices)
                    .child(self.render_machine_manager(
                        shows_connected_machine_row(&identity),
                        &state,
                        revision,
                        system,
                        backend_settings,
                        palette,
                    ))
            }
            Page::RuntimeDiagnostics => self.render_diagnostics(&state, backend_settings, palette),
            Page::Updates => self.render_updates(&state, palette),
        };
        body = body.child(section_content);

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

    fn render_overview(
        &self,
        state: &ui::State,
        system: Option<&ui::SystemView>,
        width: f32,
        palette: ShellPalette,
    ) -> Div {
        let summary = overview_summary(state, system, &local_host_name());
        let status_ink = match summary.tone {
            Tone::Success | Tone::Accent => palette.accent_graphic,
            Tone::Warning => palette.warning_ink,
            Tone::Danger => palette.danger_ink,
            Tone::Neutral => palette.secondary_ink,
        };
        let headline = if width >= 1100. { 36. } else { 28. };
        let banner = div()
            .id("management-overview-banner")
            .scene_probe("management-overview-banner")
            .role(Role::Group)
            .aria_label(format!(
                "{}, {}, {}",
                summary.status, summary.machine, summary.runtime
            ))
            .relative()
            .overflow_hidden()
            .flex()
            .items_center()
            .w_full()
            .min_h(px(154.))
            .px(px(28.))
            .py(px(20.))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(gpui::relative(0.6))
                    .max_w(px(462.))
                    .child(
                        drawing(
                            |_, _, _| (),
                            move |bounds, (), window, _| paint_mountains(window, bounds, palette),
                        )
                        .size_full(),
                    )
                    .child(div().absolute().inset_0().bg(gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(rgb(palette.chrome), 0.),
                        gpui::linear_color_stop(shell::alpha(palette.chrome, 0.), 0.55),
                    ))),
            )
            .child(
                column()
                    .relative()
                    .min_w_0()
                    .max_w(gpui::relative(0.72))
                    .gap(px(8.))
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(status_ink))
                            .child(summary.status.to_uppercase()),
                    )
                    .child(
                        div()
                            .font_family(crate::fonts::SANS_FAMILY)
                            .text_size(px(headline))
                            .line_height(px(headline + 8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(summary.machine),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(summary.runtime),
                    ),
            );

        let mut links = column().child(
            div()
                .font_family(crate::fonts::SANS_FAMILY)
                .text_size(px(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .pb(px(14.))
                .child("Manage"),
        );
        for page in MANAGE {
            let tx = self.sender.clone();
            let link = gpui_view::action_button_with_body(
                format!("management-link-{}", page.screen_id()),
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap(px(16.))
                    .child(icons::icon(page.icon(), 18., palette.accent_graphic))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(crate::fonts::SANS_FAMILY)
                            .text_size(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette.ink))
                            .child(page.label()),
                    )
                    .child(
                        div()
                            .text_size(px(18.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("›"),
                    ),
                format!("Open {}", page.label()),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(HostAction::Management(Action::Open(page)));
                }),
            )
            .w_full()
            .h(px(81.))
            .px(px(4.))
            .flex()
            .items_center()
            .justify_start()
            .border_b_1()
            .border_color(rgb(palette.divider))
            .hover(move |style| style.bg(rgb(palette.hover)));
            links = links.child(link);
        }

        let mut section = column().gap(px(30.)).child(banner);
        if let Some(cause) = summary.cause {
            section = section.child(note_box(view::safe_text(&cause), palette));
        }
        section.child(links)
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

        let more = self.management_console.more;
        let search = panels::search_frame(
            self.field(
                "service-provider-search",
                "Search providers",
                "",
                None,
                window,
                cx,
            ),
            palette,
        )
        .scene_probe("provider-search");
        let mut section = column().gap(px(14.)).child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().child(search))
                .child(div().flex_none().child(self.provider_refresh(palette))),
        );
        if more {
            section = section.child(filters);
        }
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
            let mut list = column().gap(px(2.));
            for item in &items {
                let active = selected_id.as_deref() == Some(item.id.as_str());
                let tx = self.sender.clone();
                let id = item.id.clone();
                list = list.child(body_row_button(
                    format!("management-provider-{}", item.id),
                    active,
                    palette,
                    v3_row(
                        icons::Icon::Cube,
                        view::safe_text(&item.name),
                        if item.methods.is_empty() {
                            view::safe_text(&item.id)
                        } else {
                            item.methods.join(" \u{b7} ")
                        },
                        palette,
                    )
                    .when(item.connected, |row| {
                        row.child(icons::icon(
                            icons::Icon::Check,
                            16.,
                            palette.success_graphic,
                        ))
                    })
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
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
                let facts = column()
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
                let choose = self.sender.clone();
                let add = self.sender.clone();
                let mut detail = card(palette)
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&selected.name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(action_btn(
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
                            ))
                            .child(action_btn(
                                "management-choose-model",
                                "Choose model",
                                None,
                                false,
                                palette,
                                move || {
                                    let _ = choose.try_send(HostAction::SettingsPage(54));
                                },
                            )),
                    )
                    .child(self.provider_connected_row(system, selected, palette));
                if more {
                    detail = detail.child(facts);
                } else {
                    detail = detail.child(div().flex().child(action_btn(
                        "management-add-provider",
                        "Add provider",
                        None,
                        false,
                        palette,
                        move || {
                            let _ = add.try_send(HostAction::Management(Action::More));
                        },
                    )));
                }
                section = section.child(detail);
            }
        }
        if more || items.is_empty() {
            section = section.child(div().flex().child(action_btn(
                "custom-provider",
                "Custom OpenAI endpoint",
                None,
                false,
                palette,
                {
                    let tx = self.sender.clone();
                    move || {
                        let _ = tx.try_send(HostAction::ServiceForm(Form::CustomProviders));
                    }
                },
            )));
            section =
                section.children(self.provider_connect(system, selected_id.as_deref(), window, cx));
        }
        section
    }

    fn render_provider_accounts(
        &mut self,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let accounts = account_items(system, "");
        let selected_key = self
            .management_console
            .selected_account
            .as_deref()
            .filter(|key| accounts.iter().any(|row| row.key == *key))
            .or_else(|| accounts.first().map(|row| row.key.as_str()))
            .map(str::to_owned);
        let enabled = !self.state.system_busy && !self.state.service_review_required;
        let connecting = self.management_console.connecting
            || accounts.is_empty()
            || self.state.service_attempt.is_some();

        let mut section = column().gap(px(14.));
        if let Some(notice) = &self.state.service_notice {
            section = section.child(note_box(view::safe_text(notice), palette));
        }
        if accounts.is_empty() {
            section = section.child(note_box(
                if system.is_none() {
                    view::unavailable(&self.state.system, "Provider accounts")
                } else {
                    "No provider accounts are connected.".into()
                },
                palette,
            ));
        } else {
            let mut list = column().gap(px(2.));
            for account in &accounts {
                let active = selected_key.as_deref() == Some(account.key.as_str());
                let tx = self.sender.clone();
                let key = account.key.clone();
                list = list.child(body_row_button(
                    format!("management-account-{}", account.row_id),
                    active,
                    palette,
                    v3_row(
                        icons::Icon::UserRound,
                        view::safe_text(&account.label),
                        view::safe_text(&account_line(account)),
                        palette,
                    )
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::SelectAccount(key.clone())));
                    },
                ));
            }
            section = section.child(list);
        }

        if let Some(selected) = accounts
            .iter()
            .find(|row| Some(row.key.as_str()) == selected_key.as_deref())
        {
            let mut detail = card(palette);
            if selected.credential {
                let name = self.field(
                    &format!("service-label-{}", selected.id),
                    "Display name",
                    &selected.label,
                    None,
                    window,
                    cx,
                );
                detail = detail
                    .child(panels::caps("Display name", palette))
                    .child(panels::field_frame(name, palette).max_w_full());
            }
            detail = detail.child(fact_row(
                "Connection method",
                if selected.kind == "oauth" {
                    "Sign in".into()
                } else {
                    view::safe_text(&selected.kind)
                },
                palette,
            ));
            if selected.kind == "oauth" {
                detail = detail.child(
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .child("Continue in the provider\u{2019}s sign-in window."),
                );
            }
            let form =
                |action| HostAction::ServiceForm(Form::Credential(selected.id.clone(), action));
            let mut actions = div().flex().flex_wrap().items_center().gap_2();
            if selected.credential {
                actions = actions.child(self.management_button(
                    format!("credential-{}-Save name", selected.id),
                    "Save name",
                    enabled.then(|| form(CredentialAction::Rename)),
                    Some(palette.accent_solid),
                    palette,
                ));
            }
            actions = actions.child(self.management_button(
                "management-account-connect".into(),
                "Connect account",
                Some(HostAction::Management(Action::ConnectAccount)),
                None,
                palette,
            ));
            if selected.credential {
                actions = actions.child(self.management_button(
                    format!("credential-{}-Remove", selected.id),
                    "Disconnect",
                    enabled.then(|| form(CredentialAction::Remove)),
                    Some(palette.danger_graphic),
                    palette,
                ));
            }
            detail = detail.child(actions);
            let secondary = secondary_account_actions(selected);
            if self.management_console.more && !secondary.is_empty() {
                let mut extra = div().flex().flex_wrap().items_center().gap_2();
                for (name, action) in secondary {
                    extra = extra.child(self.management_button(
                        format!("credential-{}-{name}", selected.id),
                        name,
                        enabled.then(|| form(action)),
                        None,
                        palette,
                    ));
                }
                detail = detail.child(extra);
            }
            section = section.child(detail);
        }
        if connecting {
            section = section.child(self.provider_forms(system, window, cx));
        }
        section
    }

    fn render_mcp_servers(
        &mut self,
        state: &ui::State,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let search = panels::search_frame(
            self.field(
                MCP_SEARCH,
                "Search MCP servers, resources, and templates",
                "",
                None,
                window,
                cx,
            ),
            palette,
        );
        let more = self.management_console.more;
        let query = self.field_text(MCP_SEARCH);
        let items = mcp_servers(system, &query);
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
                    mcp_empty_note(&query).into()
                },
                palette,
            ));
        } else {
            let mut list = column().gap(px(2.));
            for item in &items {
                let active = selected_key.as_deref() == Some(item.key.as_str());
                let tx = self.sender.clone();
                let key = item.key.clone();
                list = list.child(body_row_button(
                    format!("management-mcp-{}", item.key),
                    active,
                    palette,
                    v3_row(
                        icons::Icon::Cube,
                        view::safe_text(&item.name),
                        view::safe_text(&mcp_summary_line(system, item)),
                        palette,
                    )
                    .when(item.state == "connected", |row| {
                        row.child(icons::icon(
                            icons::Icon::Check,
                            16.,
                            palette.success_graphic,
                        ))
                    })
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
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
                let connected = selected.state == "connected";
                let (resources, templates) = mcp_catalog(system, &selected.name);
                let names = if resources.is_empty() {
                    "No resources advertised".to_owned()
                } else {
                    resources.join(" \u{b7} ")
                };
                let toggle = self.sender.clone();
                let viewer = self.sender.clone();
                let mut detail = card(palette)
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&selected.name)),
                    )
                    .child(
                        div()
                            .text_color(rgb(palette.secondary_ink))
                            .child(view::safe_text(&mcp_summary_line(system, selected))),
                    )
                    .child(body_row_button(
                        "management-mcp-resources".into(),
                        false,
                        palette,
                        v3_row(
                            icons::Icon::Layers,
                            "Resources".into(),
                            view::safe_text(&names),
                            palette,
                        )
                        .child(icons::icon(
                            icons::Icon::ChevronRight,
                            16.,
                            palette.secondary_ink,
                        )),
                        move || {
                            let _ =
                                toggle.try_send(HostAction::Management(Action::ToggleResources));
                        },
                    ));
                if self.management_console.resources_open {
                    for name in &resources {
                        detail = detail.child(fact_row("Resource", view::safe_text(name), palette));
                    }
                    for name in &templates {
                        detail = detail.child(fact_row("Template", view::safe_text(name), palette));
                    }
                }
                detail = detail.child(body_row_button(
                    "management-mcp-viewer".into(),
                    false,
                    palette,
                    v3_row(
                        icons::Icon::Cube,
                        "Result viewer".into(),
                        "Interactive content".into(),
                        palette,
                    )
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
                    move || {
                        let _ = viewer.try_send(HostAction::OpenScreen(100));
                    },
                ));
                let enabled = !self.state.system_busy && !self.state.service_review_required;
                detail = detail.child(self.connected_switch_row(
                    "management-mcp-connected".into(),
                    connected,
                    enabled,
                    HostAction::ServiceForm(Form::Mcp(
                        selected.name.clone(),
                        mcp_switch_action(connected),
                    )),
                    palette,
                ));
                if !connected {
                    detail = detail.child(fact_row(
                        "Status",
                        view::safe_text(&selected.state),
                        palette,
                    ));
                }
                section = section.child(detail);
            }
        }
        if let Some(system) = system.filter(|_| more) {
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
        let search = panels::search_frame(
            self.field(SKILL_SEARCH, "Search skills", "", None, window, cx),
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

        let more = self.management_console.more;
        let mut section = column().gap(px(14.)).child(search);
        if more || filter != SkillFilter::All {
            section = section.child(filters);
        }
        if let (Some(rev), Some(view)) = (revision, system) {
            let controls = management::skill_choices(
                view,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
            );
            if !controls.is_empty() {
                section = section.child(self.skill_conflict_cards(rev, view, &controls, palette));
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
            let mut list = column().gap(px(2.));
            for item in &items {
                let active = selected_id.as_deref() == Some(item.id.as_str());
                let tx = self.sender.clone();
                let id = item.id.clone();
                list = list.child(body_row_button(
                    format!("management-skill-{}", item.id),
                    active,
                    palette,
                    v3_row(
                        icons::Icon::Cube,
                        view::safe_text(&item.name),
                        format!(
                            "{} \u{b7} {}",
                            skill_activation_badge(item).0,
                            skill_scope_label(item.scope.as_deref())
                        ),
                        palette,
                    )
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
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
                let source = format!(
                    "Source \u{b7} {} \u{b7} {}",
                    skill_source_label(selected.source.as_deref()),
                    skill_scope_label(selected.scope.as_deref())
                );
                let tx = self.sender.clone();
                let detail = card(palette)
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&selected.name)),
                    )
                    .child(div().text_color(rgb(palette.secondary_ink)).child(source))
                    .when(!selected.conflict_ids.is_empty(), |detail| {
                        detail.child(action_btn(
                            "management-skill-conflict",
                            "Skill conflict",
                            None,
                            false,
                            palette,
                            move || {
                                let _ = tx.try_send(HostAction::Management(Action::SkillFilter(
                                    SkillFilter::Conflicts,
                                )));
                            },
                        ))
                    })
                    .when(more, |detail| {
                        detail
                            .child(fact_row("ID", view::safe_text(&selected.id), palette))
                            .child(fact_row(
                                "Activation",
                                skill_activation_detail(&selected.activation),
                                palette,
                            ))
                            .child(fact_row(
                                "Invocation",
                                skill_invocation_label(selected.slash, selected.autoinvoke)
                                    .to_owned(),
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
                            ))
                    });
                section = section.child(detail);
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
        let search = panels::search_frame(
            self.field(PLUGIN_SEARCH, "Search plugins", "", None, window, cx),
            palette,
        );
        let query = self.field_text(PLUGIN_SEARCH);
        let inventory = management::PluginInventory::from_view(system);
        let mut section = column().gap(px(14.)).child(search);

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
                    let mut list = column().id("management-plugin-list").gap(px(2.));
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
                        list = list.child(body_row_button(
                            format!("management-plugin-{}", entry.id),
                            active,
                            palette,
                            v3_row(
                                icons::Icon::Cube,
                                view::safe_text(entry.id),
                                subtitle,
                                palette,
                            )
                            .child(icons::icon(
                                icons::Icon::ChevronRight,
                                16.,
                                palette.secondary_ink,
                            )),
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
                            Some(tools) if tools.is_empty() => "No supplied tools".into(),
                            Some(tools) => tools
                                .iter()
                                .map(|tool| view::safe_text(tool))
                                .collect::<Vec<_>>()
                                .join(", "),
                            None => "Tools not provided".into(),
                        };
                        section = section.child(
                            card(palette)
                                .scene_probe("management-plugin-detail")
                                .debug_selector(|| "management-plugin-detail".into())
                                .child(
                                    div()
                                        .text_size(px(18.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(selected.id)),
                                )
                                .child(div().text_color(rgb(palette.secondary_ink)).child(format!(
                                    "{} · {tools_text}",
                                    plugin_kind_label(selected.kind)
                                )))
                                .child("Plugin configuration lives on the connected machine."),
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
        let mut section = column().gap(px(14.)).child(
            div()
                .relative()
                .h(px(154.))
                .w_full()
                .overflow_hidden()
                .rounded(px(tokens::RADIUS_CONTROL))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(gpui::relative(0.7))
                        .max_w(px(462.))
                        .child(
                            drawing(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    paint_mountains(window, bounds, palette)
                                },
                            )
                            .size_full(),
                        )
                        .child(div().absolute().inset_0().bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(rgb(palette.chrome), 0.),
                            gpui::linear_color_stop(shell::alpha(palette.chrome, 0.), 0.5),
                        ))),
                )
                .child(
                    column()
                        .absolute()
                        .top(px(42.))
                        .left(px(28.))
                        .gap(px(10.))
                        .child(panels::caps("Linked assistant", palette))
                        .child(
                            div()
                                .text_size(px(34.))
                                .line_height(px(40.))
                                .text_color(rgb(palette.ink))
                                .child("Dots"),
                        ),
                ),
        );
        if let (Some(rev), Some(view)) = (revision, system) {
            let body = management::body_with_remote(
                view,
                management::Tab::Dots,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
                state.system_busy,
                state.remote_pending,
            );
            let (on, toggle) = dots_switch(&body.controls);
            let source = view.source.clone();
            let tx = self.sender.clone();
            let enabled = toggle.is_some();
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child("Available to this workspace")
                    .child(pref_toggle_button(
                        "management-dots-available".into(),
                        "Available to this workspace".into(),
                        on,
                        enabled,
                        palette,
                        Rc::new(move || {
                            if let Some(change) = toggle.clone() {
                                let _ = tx.try_send(HostAction::SystemChange(
                                    rev,
                                    source.clone(),
                                    change,
                                ));
                            }
                        }),
                    )),
            );
            let status: Vec<String> = management::dots_status_rows(view)
                .into_iter()
                .filter(|(label, _)| {
                    matches!(
                        *label,
                        "Configuration" | "Dots connection" | "Computer readiness"
                    )
                })
                .map(|(label, value)| format!("{label}: {}", view::safe_text(&value)))
                .collect();
            let status = div()
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child(status.join(" · "));
            let mut actions = div().flex().flex_wrap().gap_2();
            for control in body.controls {
                if matches!(
                    control.change,
                    ui::SystemChange::DotsAccess(ui::DotsAccess::Revoke { .. })
                        | ui::SystemChange::DotsAccess(ui::DotsAccess::Allow {
                            already_enabled: false,
                            ..
                        })
                ) {
                    continue;
                }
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
            section = section.child(super::settings_pages::PrefMore::new(
                "management-dots-more",
                vec![status.into_any_element(), actions.into_any_element()],
                palette,
            ));
            if state.system_busy {
                section = section.child(note_box("Applying Dots change…", palette));
            }
        } else {
            section = section.child(note_box(view::unavailable(&state.system, "Dots"), palette));
        }

        let linked = dots_origin_sessions(sessions);
        let mut threads = column();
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
                    v3_row(
                        icons::Icon::MessagesSquare,
                        view::safe_text(&row.title),
                        if row.running {
                            "From Dots · running".into()
                        } else {
                            "From Dots · idle".into()
                        },
                        palette,
                    )
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
                    move || {
                        let _ =
                            tx.try_send(HostAction::Management(Action::OpenSession(id.clone())));
                    },
                ));
            }
        }
        let tx = self.sender.clone();
        section.child(threads).child(
            action_btn(
                "management-dots-integrations",
                "Integration settings",
                None,
                false,
                palette,
                move || {
                    let _ = tx.try_send(HostAction::Management(Action::OpenIntegrations));
                },
            )
            .w_full(),
        )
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
        const BROWSER_SEARCH: &str = "management-browser-search";
        let search = panels::search_frame(
            self.field(BROWSER_SEARCH, "Search browser", "", None, window, cx),
            palette,
        );
        let query = self.field_text(BROWSER_SEARCH);
        let targets = browser_targets(system, &query);
        let selected = self
            .management_console
            .selected_browser
            .and_then(|key| targets.iter().find(|target| target.key == key))
            .or_else(|| targets.first());
        let mut section = column().gap(px(14.)).child(search);
        if targets.is_empty() {
            section = section.child(note_box("No browser target matches this search.", palette));
        } else {
            let mut list = column().gap(px(2.));
            for target in &targets {
                let active = selected.is_some_and(|selected| selected.key == target.key);
                let tx = self.sender.clone();
                let key = target.key;
                list = list.child(body_row_button(
                    format!("management-browser-target-{key}"),
                    active,
                    palette,
                    v3_row(
                        icons::Icon::Globe,
                        target.name.into(),
                        target.summary.clone(),
                        palette,
                    )
                    .child(icons::icon(
                        icons::Icon::ChevronRight,
                        16.,
                        palette.secondary_ink,
                    )),
                    move || {
                        let _ = tx.try_send(HostAction::Management(Action::SelectBrowser(key)));
                    },
                ));
            }
            section = section.child(list);
        }
        if system.is_none() {
            section = section.child(note_box(browser_empty_note(false, &state.system), palette));
        }

        let body = system.map(|view| {
            management::body_with_remote(
                view,
                management::Tab::Browser,
                state.chat.session.as_ref().map(|row| row.id.as_str()),
                state.system_busy,
                state.remote_pending,
            )
        });
        if let Some(target) = selected {
            let mut detail = card(palette)
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(target.name),
                )
                .child(
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .child(target.summary.clone()),
                );
            for (title, line, lost) in &target.tabs {
                detail = detail.child(
                    v3_row(
                        icons::Icon::Globe,
                        view::safe_text(title),
                        view::safe_text(line),
                        palette,
                    )
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(palette.divider)),
                );
                if *lost {
                    detail = detail.child(note_box("Target lost", palette));
                }
            }
            if let (Some(rev), Some(view), Some(body)) = (revision, system, &body) {
                if target.key == "isolated" {
                    detail = detail.child(panels::field_frame(
                        self.field("browser-url", "Isolated browser URL", "", None, window, cx),
                        palette,
                    ));
                }
                let mut actions = div().flex().flex_wrap().gap_2();
                let mut switch = None;
                for control in &body.controls {
                    if browser_control_target(&control.change) != Some(target.key) {
                        continue;
                    }
                    let is_switch = matches!(
                        (&control.change, target.active),
                        (ui::SystemChange::IsolatedBrowserStop, true)
                            | (ui::SystemChange::IsolatedBrowserStart { .. }, false)
                    ) && target.key == "isolated";
                    if is_switch {
                        switch = Some((control.enabled, control.change.clone()));
                    } else if control.enabled {
                        actions = actions.child(self.management_button(
                            format!("management-browser-{}", control.label),
                            &control.label,
                            Some(HostAction::SystemChange(
                                rev,
                                view.source.clone(),
                                control.change.clone(),
                            )),
                            None,
                            palette,
                        ));
                    } else {
                        actions = actions.child(disabled_btn(
                            format!("management-browser-disabled-{}", control.label),
                            &control.label,
                            palette,
                        ));
                    }
                }
                detail = detail.child(actions);
                detail = match switch {
                    Some((enabled, change)) => detail.child(self.switch_row(
                        "management-browser-active".into(),
                        "Active",
                        target.active,
                        enabled,
                        HostAction::SystemChange(rev, view.source.clone(), change),
                        palette,
                    )),
                    None => detail.child(fact_row(
                        "Active",
                        if target.active { "Yes" } else { "No" }.into(),
                        palette,
                    )),
                };
            }
            section = section.child(detail);
        }
        if let Some(body) = &body
            && let Some(reason) = management::browser_blocked_reason(
                &body.controls,
                state.chat.session.is_some(),
                state.system_busy || state.remote_pending.is_some(),
            )
        {
            section = section.child(
                div()
                    .id("management-browser-blocked")
                    .role(gpui::Role::Group)
                    .aria_label(reason)
                    .child(note_box(reason, palette)),
            );
        }
        if self.management_console.more {
            let mut facts = card(palette).child(panels::caps("Reported browser state", palette));
            for (label, value) in browser_rows(system, state.interaction.as_ref()) {
                facts = facts.child(fact_row(label, value, palette));
            }
            section = section.child(facts);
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
        section.child(super::settings_pages::PrefMore::new(
            "management-browser-more",
            vec![links.into_any_element()],
            palette,
        ))
    }

    fn render_machine_manager(
        &self,
        local_row: bool,
        state: &ui::State,
        revision: Option<u64>,
        system: Option<&ui::SystemView>,
        backend_settings: Option<&ui::BackendSettings>,
        palette: ShellPalette,
    ) -> Div {
        let (phase_label, phase_tone, phase_detail) = connection_summary(&state.connection.phase);
        let mode = match state.settings.mode {
            Mode::Own => "Own backend",
            Mode::Shared => "Shared backend",
        };
        let settings_tx = self.sender.clone();
        let mut overview = card(palette)
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child("Connected machine"),
            )
            .child(state_mark(phase_label, phase_tone, palette));
        let mut facts = column()
            .child(fact_row("Backend mode", mode.into(), palette))
            .child(fact_row("Connection", phase_detail, palette));
        if let Some(settings) = backend_settings {
            let awake = match &settings.keep_awake {
                Read::Ready(keep) => keep.message.clone().unwrap_or_else(|| keep.state.clone()),
                Read::Loading => "Reading keep-awake status…".into(),
                Read::Failed(error) => view::safe_text(error),
                Read::Unavailable => "Not loaded".into(),
            };
            facts = facts.child(fact_row("Keep awake", awake, palette));
        }

        let pair_tx = self.sender.clone();
        overview = overview.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(action_btn(
                    "management-pair-device",
                    "Pair a device",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = pair_tx.try_send(HostAction::OpenScreen(67));
                    },
                ))
                .child(action_btn(
                    "management-open-machine-settings",
                    "Machine settings",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = settings_tx.try_send(HostAction::SettingsPage(59));
                    },
                )),
        );
        overview = overview.child(super::settings_pages::PrefMore::new(
            "management-machine-more",
            vec![facts.into_any_element()],
            palette,
        ));
        let device = v3_row(
            icons::Icon::Cube,
            "Connected machine".into(),
            mode.into(),
            palette,
        )
        .py(px(10.))
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(icons::icon(
            icons::Icon::Check,
            16.,
            palette.success_graphic,
        ));
        let mut section = column()
            .gap(px(14.))
            .when(local_row, |section| section.child(device))
            .child(overview);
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
            if local_row || self.management_console.more || issued.is_some() {
                section = section.child(remote_card);
            }
        } else {
            section = section.child(note_box(
                view::unavailable(&state.system, "Remote & pairing"),
                palette,
            ));
        }

        section
    }

    fn render_diagnostics(
        &self,
        state: &ui::State,
        backend_settings: Option<&ui::BackendSettings>,
        palette: ShellPalette,
    ) -> Div {
        let (connection_label, _, _) = connection_summary(&state.connection.phase);
        let running = view::visible(&state.sessions, state.connection.revision())
            .map_or(0, |page| {
                page.items.iter().filter(|row| row.running).count()
            });
        let stats = div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .child(stat_card(
                "Connection",
                connection_label.to_owned(),
                palette,
            ))
            .child(stat_card("Running", running.to_string(), palette))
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

        let mut section = column().gap(px(14.)).child(
            card(palette)
                .flex_shrink_0()
                .debug_selector(|| "diagnostics-latency".into())
                .child(
                    div()
                        .text_size(px(34.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(round_trip_label(
                            backend_settings.and_then(|settings| settings.round_trip_ms),
                        )),
                )
                .child(
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .child("Round trip to the backend"),
                ),
        );
        section = section.children(
            [
                ("Transport", transport_label(state.connection.mode)),
                ("Projection delay", "Runtime does not measure it".to_owned()),
                ("Active streams", "Runtime does not measure it".to_owned()),
                (
                    "Last interruption",
                    "Runtime does not measure it".to_owned(),
                ),
            ]
            .map(|(title, value)| {
                v3_row(icons::Icon::Activity, title.to_owned(), value, palette)
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
            }),
        );
        section = section.children(
            diagnostics_rows(state, management::now_ms())
                .into_iter()
                .map(|(title, value)| {
                    v3_row(icons::Icon::Activity, title, value, palette)
                        .py(px(10.))
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                }),
        );
        let more = self.management_console.more;
        if more {
            section = section.child(stats);
        }
        if let Some(settings) = backend_settings.filter(|_| more) {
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
        } else if more {
            section = section.child(note_box(
                view::unavailable(&state.backend_settings, "Diagnostics"),
                palette,
            ));
        }
        let reconnect = self.sender.clone();
        let preferences = self.sender.clone();
        section.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(action_btn(
                    "management-diagnostics-reconnect",
                    "Reconnect",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = reconnect.try_send(HostAction::Intent(Intent::RetryConnection));
                    },
                ))
                .child(action_btn(
                    "management-diagnostics-preferences",
                    "Diagnostic preferences",
                    None,
                    false,
                    palette,
                    move || {
                        let _ = preferences
                            .try_send(HostAction::Management(Action::DiagnosticPreferences));
                    },
                )),
        )
    }

    fn render_updates(&self, state: &ui::State, palette: ShellPalette) -> Div {
        let summary = updates_summary(
            &state.desktop_update,
            &state.connection.phase,
            self.update_relaunch_blocked(),
            self.update_relaunch.attempted(),
        );
        let hero = div()
            .debug_selector(|| "management-updates-banner".into())
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(6.))
            .w_full()
            .min_h(px(154.))
            .px(px(28.))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(gpui::relative(0.5))
                    .max_w(px(462.))
                    .child(
                        drawing(
                            |_, _, _| (),
                            move |bounds, (), window, _| paint_mountains(window, bounds, palette),
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .relative()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(palette.success_ink))
                    .child(format!("INSTALLED \u{b7} {}", summary.current_version)),
            )
            .child(
                div()
                    .relative()
                    .text_size(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(summary.status_label),
            );
        let mut status_card = card(palette)
            .child(state_mark(
                summary.status_label,
                summary.status_tone,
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
        column()
            .gap(px(14.))
            .child(hero)
            .child(status_card.child(actions))
    }
}

fn browser_empty_note<T>(loaded: bool, read: &Read<ui::AtRevision<T>>) -> String {
    if loaded {
        "No browser is paired or running.".into()
    } else {
        view::unavailable(read, "Browser targets")
    }
}

#[cfg(test)]
mod browser_note_tests {
    use super::*;

    #[test]
    fn a_loaded_browser_page_with_nothing_paired_does_not_claim_to_be_unavailable() {
        let idle: Read<ui::AtRevision<()>> = Read::Unavailable;
        assert_eq!(
            browser_empty_note(true, &idle),
            "No browser is paired or running."
        );
        assert!(browser_empty_note(false, &idle).contains("unavailable"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        DisplayValue, ModelCatalog, ModelIdentity, ModelItem, ModelSource, SessionRow, SystemView,
    };

    fn fields(pairs: Vec<(&str, DisplayValue)>) -> DisplayValue {
        DisplayValue::Fields(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    fn text(value: &str) -> DisplayValue {
        DisplayValue::Text(value.to_owned())
    }

    #[test]
    fn a_provider_account_row_names_its_state_and_provider_and_connecting_closes_with_the_page() {
        let account = fields(vec![
            ("type", text("credential")),
            ("id", text("work")),
            ("status", text("connected")),
        ]);
        let mut system = sample_system();
        system.sections.insert(
            "Providers".to_owned(),
            DisplayValue::List(vec![fields(vec![
                ("id", text("openai")),
                ("connections", DisplayValue::List(vec![account])),
            ])]),
        );
        let accounts = account_items(Some(&system), "");
        assert!(accounts[0].credential);
        assert!(account_line(&accounts[0]).starts_with("connected · "));

        let mut state = State {
            connecting: true,
            ..State::default()
        };
        state.select(Page::ProviderAccounts);
        assert!(!state.connecting);
    }

    #[test]
    fn same_named_accounts_and_mcp_resources_keep_their_own_row_ids() {
        let provider = |id: &str, accounts: &[&str]| {
            let connections = accounts
                .iter()
                .map(|account| fields(vec![("type", text("credential")), ("id", text(account))]))
                .collect();
            fields(vec![
                ("id", text(id)),
                ("connections", DisplayValue::List(connections)),
            ])
        };
        let resource = || {
            fields(vec![
                ("name", text("readme")),
                ("uri", text("file:///README.md")),
            ])
        };
        let mut system = sample_system();
        system.sections.insert(
            "Providers".to_owned(),
            DisplayValue::List(vec![
                provider("anthropic", &["shared", "solo"]),
                provider("openai", &["shared"]),
            ]),
        );
        system.sections.remove("MCP servers");
        system.sections.insert(
            "MCP resources".to_owned(),
            DisplayValue::List(vec![resource(), resource()]),
        );
        let accounts = account_items(Some(&system), "");
        let rows: Vec<_> = accounts.iter().map(|row| row.row_id.as_str()).collect();
        assert_eq!(rows, ["anthropic:shared", "solo", "openai:shared"]);
        let resources = mcp_items(Some(&system), "");
        let keys: Vec<_> = resources.iter().map(|item| item.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "Resource:readme:file:///README.md",
                "Resource:readme:file:///README.md#2"
            ]
        );
    }

    #[test]
    fn an_empty_mcp_inventory_is_not_reported_as_a_failed_search() {
        assert_eq!(
            mcp_empty_note(""),
            "No MCP servers, resources, or templates are reported for this folder."
        );
        assert_eq!(
            mcp_empty_note("docs"),
            "No MCP servers, resources, or templates match."
        );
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

    fn section(system: &mut SystemView, name: &str, rows: DisplayValue) {
        system.sections.insert(name.to_owned(), rows);
    }

    #[test]
    fn a_made_up_skill_conflict_shows_both_sources_and_a_choice_for_each() {
        let mut system = sample_system();
        let skill = |id: &str, scope: &str| {
            fields(vec![
                ("id", text(id)),
                ("name", text("release")),
                ("scope", text(scope)),
                ("location", text(&format!("/synthetic/{id}"))),
            ])
        };
        section(
            &mut system,
            "Skills",
            DisplayValue::List(vec![
                skill("skill-a", "global"),
                skill("skill-b", "project"),
            ]),
        );
        let conflicting = |id: &str, other: &str| {
            fields(vec![
                ("id", text(id)),
                ("name", text("release")),
                ("state", text("active")),
                (
                    "conflicts",
                    DisplayValue::List(vec![fields(vec![
                        ("type", text("skill")),
                        ("id", text(other)),
                    ])]),
                ),
            ])
        };
        section(
            &mut system,
            "Session skills",
            DisplayValue::List(vec![
                conflicting("skill-a", "skill-b"),
                conflicting("skill-b", "skill-a"),
            ]),
        );
        let controls = management::skill_choices(&system, Some("ses-1"));
        let cards = skill_conflict_cards_of(&system, &controls);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Choose the release skill");
        assert_eq!(
            cards[0].sources,
            ["/synthetic/skill-a", "/synthetic/skill-b"]
        );
        assert_eq!(
            cards[0]
                .choices
                .iter()
                .map(|(label, control)| (label.as_str(), control.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Project skill", "Keep skill-b over skill-a"),
                ("Personal skill", "Keep skill-a over skill-b")
            ]
        );
    }

    #[test]
    fn a_provider_offers_a_switch_only_when_switching_it_has_an_operation() {
        let mut system = sample_system();
        let provider = |system: &SystemView, id: &str| {
            provider_items(Some(system), None, "", ProviderFilter::All)
                .into_iter()
                .find(|item| item.id == id)
                .unwrap()
        };
        let two = provider(&system, "anthropic");
        assert_eq!(
            provider_connection(Some(&system), &two),
            ProviderConnection::Value
        );
        section(
            &mut system,
            "Providers",
            DisplayValue::List(vec![fields(vec![
                ("id", text("openai")),
                (
                    "connections",
                    DisplayValue::List(vec![fields(vec![
                        ("type", text("credential")),
                        ("id", text("cred-9")),
                    ])]),
                ),
            ])]),
        );
        let one = provider(&system, "openai");
        assert_eq!(
            provider_connection(Some(&system), &one),
            ProviderConnection::Disconnect("cred-9".into())
        );
    }

    #[test]
    fn set_default_and_refresh_are_the_account_actions_kept_under_more() {
        let system = sample_system();
        let accounts = account_items(Some(&system), "");
        let oauth = accounts.iter().find(|row| row.id == "cred-1").unwrap();
        assert_eq!(
            secondary_account_actions(oauth),
            [("Refresh credential", CredentialAction::Refresh)]
        );
    }

    #[test]
    fn an_mcp_server_row_counts_its_resources_and_is_found_by_their_names() {
        let mut system = sample_system();
        section(
            &mut system,
            "MCP resources",
            DisplayValue::List(vec![fields(vec![
                ("server", text("docs")),
                ("name", text("release notes")),
            ])]),
        );
        let servers = mcp_servers(Some(&system), "release");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "docs");
        assert_eq!(
            mcp_summary_line(Some(&system), &servers[0]),
            "1 resource \u{b7} 0 templates"
        );
        assert_eq!(mcp_switch_action(true), McpAction::Disconnect);
        assert_eq!(mcp_switch_action(false), McpAction::Connect);
    }

    #[test]
    fn browser_targets_are_three_and_an_unavailable_tab_is_marked_lost() {
        let mut system = sample_system();
        section(
            &mut system,
            "Paired browser",
            fields(vec![("state", text("connected"))]),
        );
        section(
            &mut system,
            "Paired browser tabs",
            DisplayValue::List(vec![fields(vec![
                ("title", text("Release notes")),
                ("status", text("unavailable")),
            ])]),
        );
        let targets = browser_targets(Some(&system), "");
        assert_eq!(
            targets.iter().map(|target| target.name).collect::<Vec<_>>(),
            ["Chrome", "New tab", "Isolated browser"]
        );
        assert_eq!(targets[0].summary, "Paired \u{b7} 1 tab");
        assert!(targets[0].tabs[0].2);
        assert!(!targets[2].active);
    }

    #[test]
    fn a_signed_in_machine_manager_lists_account_devices_instead_of_a_stand_in_row() {
        assert!(!shows_connected_machine_row(&access::Identity::SignedIn));
        assert!(shows_connected_machine_row(&access::Identity::SignedOut));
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
            configured: Vec::new(),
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
            agents: Vec::new(),
            location_default: None,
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

    fn ready_state(mode: Mode, endpoint: Option<&str>) -> ui::State {
        let mut state = ui::State::default();
        state.settings.mode = mode;
        state.settings.shared_endpoint = endpoint.map(str::to_owned);
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "0.4.0".to_owned(),
            pid: 42,
        };
        state
    }

    fn timed_system(round_trip: &str) -> SystemView {
        let mut system = sample_system();
        system
            .sections
            .insert(management::SERVER_ROUND_TRIP.to_owned(), text(round_trip));
        system
    }

    #[test]
    fn overview_banner_names_this_machine_and_its_measured_round_trip() {
        let system = timed_system("44 ms");
        let local = overview_summary(
            &ready_state(Mode::Shared, None),
            Some(&system),
            "Studio-Mac",
        );
        assert_eq!(local.status, "Connected · Local");
        assert_eq!(local.machine, "Studio-Mac");
        assert_eq!(local.runtime, "Shared runtime · 44 ms");

        let loopback = overview_summary(
            &ready_state(Mode::Shared, Some("http://127.0.0.1:4096")),
            Some(&system),
            "Studio-Mac",
        );
        assert_eq!(loopback.status, "Connected · Local");
        assert_eq!(loopback.machine, "Studio-Mac");

        let remote = overview_summary(
            &ready_state(Mode::Shared, Some("https://build.example.invalid:7443")),
            Some(&system),
            "Studio-Mac",
        );
        assert_eq!(remote.status, "Connected · Remote");
        assert_eq!(remote.machine, "build.example.invalid");
    }

    #[test]
    fn overview_banner_never_reports_a_round_trip_it_did_not_measure() {
        let own = overview_summary(&ready_state(Mode::Own, None), None, "Studio-Mac");
        assert_eq!(own.runtime, "Managed local runtime · latency not measured");

        let system = timed_system("44 ms");
        let offline = overview_summary(&ui::State::default(), Some(&system), "Studio-Mac");
        assert_eq!(offline.status, "Not connected · Local");
        assert_eq!(offline.runtime, "Shared runtime");
    }

    #[test]
    fn overview_manage_list_offers_the_v3_destinations_in_order() {
        assert_eq!(
            MANAGE.map(Page::label),
            [
                "Provider registry",
                "MCP servers",
                "Skills",
                "Plugins",
                "Dots",
                "Browser targets",
                "Machine manager",
                "Runtime diagnostics",
                "Updates",
            ]
        );
    }

    #[test]
    fn the_diagnostics_headline_never_reports_an_unmeasured_round_trip() {
        assert_eq!(round_trip_label(Some(44)), "44 ms");
        assert_eq!(round_trip_label(None), "Not measured");
    }

    #[test]
    fn the_dots_switch_is_on_only_while_access_can_be_revoked() {
        let control = |enabled| management::Control {
            label: "Revoke access".into(),
            change: ui::SystemChange::DotsAccess(ui::DotsAccess::Revoke {
                expected_revision: 3,
            }),
            enabled,
        };
        let (on, change) = dots_switch(&[control(true)]);
        assert!(on && change.is_some());
        let (on, change) = dots_switch(&[control(false)]);
        assert!(on && change.is_none());
        let (on, change) = dots_switch(&[]);
        assert!(!on && change.is_none());
    }

    #[test]
    fn dots_origin_filter_keeps_only_dots_sessions() {
        let row = |id: &str, origin: Option<&str>| SessionRow {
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
            running: false,
            waiting: false,
        };
        let items = [
            row("a", Some("dots")),
            row("b", Some("dots-executor")),
            row("c", None),
        ];
        assert_eq!(dots_origin_sessions(&items).len(), 2);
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

    #[test]
    fn diagnostics_show_running_routes_and_mark_old_or_disconnected_readings_stale() {
        let mut state = ui::State::default();
        let row = |state: &ui::State, now: u64, title: &str| {
            diagnostics_rows(state, now)
                .into_iter()
                .find(|row| row.0 == title)
                .map(|row| row.1)
                .unwrap_or_else(|| panic!("no {title} row"))
        };
        assert_eq!(row(&state, 0, "Active workload"), "not read yet");
        assert_eq!(row(&state, 0, "Monitoring reading"), "not reported");
        state.workload = Some(ui::Workload {
            read_at: 1_000,
            running: Some(2),
            waiting: Some(1),
            routes: vec![ui::RunningRoute {
                title: "Release planning".into(),
                provider: Some("openai".into()),
                model: Some("gpt".into()),
                effort: Some("high".into()),
                profile: Some("work".into()),
                source: ui::RouteSource::Session,
            }],
            open: Some(ui::OpenWork {
                shells: 1,
                subagents: 3,
            }),
        });
        assert_eq!(
            row(&state, 1_000, "Release planning"),
            "openai/gpt \u{b7} high \u{b7} work"
        );
        assert_eq!(row(&state, 1_000, "1 more running Sessions"), "in Sessions");
        assert_eq!(
            row(&state, 1_000, "This Session"),
            "1 shells running \u{b7} 3 subagents"
        );
        assert!(row(&state, 1_000, "Active workload").starts_with("2 running \u{b7} 1 waiting"));
        assert!(row(&state, 1_000, "Active workload").ends_with("stale"));
        let route = |source, model: Option<&str>| {
            route_label(&ui::RunningRoute {
                title: "Work".into(),
                provider: model.map(|_| "openai".into()),
                model: model.map(str::to_owned),
                source,
                ..Default::default()
            })
        };
        assert_eq!(
            route(ui::RouteSource::Default, Some("gpt")),
            "openai/gpt \u{b7} default"
        );
        assert_eq!(
            route(ui::RouteSource::DefaultFailed, None),
            "default model failed to load"
        );
        assert_eq!(
            route(ui::RouteSource::NoDefault, None),
            "no default model set"
        );
        assert!(!reading_time(1_000, 16_000, true).ends_with("stale"));
        assert!(reading_time(1_000, 16_001, true).ends_with("stale"));
    }
}
