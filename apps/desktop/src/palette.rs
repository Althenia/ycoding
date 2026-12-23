use crate::slash::advertised_slash_commands;
use crate::ui::{Page, SessionRow};
use crate::view::{RequestKey, rail_groups, workspace_base};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Group {
    Gate,
    View,
    Session,
    Model,
    Autonomy,
    Usage,
    WorkspaceGit,
    ProvidersMcp,
    Navigation,
    Customize,
    Settings,
    System,
    Results,
}

impl Group {
    pub const ORDER: [Self; 12] = [
        Self::Gate,
        Self::View,
        Self::Session,
        Self::Model,
        Self::Autonomy,
        Self::Usage,
        Self::WorkspaceGit,
        Self::ProvidersMcp,
        Self::Navigation,
        Self::Customize,
        Self::Settings,
        Self::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gate => "Needs you",
            Self::View => "View",
            Self::Session => "Session",
            Self::Model => "Model",
            Self::Autonomy => "Autonomy",
            Self::Usage => "Usage",
            Self::WorkspaceGit => "Workspace & Git",
            Self::ProvidersMcp => "Providers & MCP",
            Self::Navigation => "Navigation",
            Self::Customize => "Customize",
            Self::Settings => "Settings",
            Self::System => "System",
            Self::Results => "Results",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Answer {
    Deny,
    Once,
    Always,
}

impl Answer {
    pub const ALL: [Self; 3] = [Self::Deny, Self::Once, Self::Always];

    pub fn label(self) -> &'static str {
        match self {
            Self::Deny => "Deny",
            Self::Once => "Allow once",
            Self::Always => "Allow for this Session",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Deny => "n",
            Self::Once => "y",
            Self::Always => "a",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|answer| answer.label() == label)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Run {
    NewChat,
    Refresh,
    Show(Page),
    OpenSession(String),
    Theme(&'static str),
    Command {
        name: &'static str,
        session: Option<String>,
    },
    BranchDiff {
        session: Option<String>,
    },
    SessionChange {
        kind: &'static str,
        session: String,
    },
    SteerDraft {
        revision: u64,
        session: String,
    },
    Gate {
        key: RequestKey,
        answer: Answer,
    },
    RefreshInteraction,
    RequestChrome,
    RequestMacos,
    ToggleAnimations,
    ToggleSwitcher,
    ToggleCompanion,
    CompanionWindow,
    OpenScreenIndex,
    Mention,
    Workbench(crate::workbench::Command),
    CheckForUpdates,
}

impl Run {
    fn session(&self) -> Option<Option<&str>> {
        match self {
            Self::Command { session, .. } | Self::BranchDiff { session } => {
                Some(session.as_deref())
            }
            Self::SessionChange { session, .. } | Self::SteerDraft { session, .. } => {
                Some(Some(session))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Action {
    pub id: String,
    pub group: Group,
    pub label: String,
    pub detail: Option<String>,
    pub shortcut: Option<String>,
    pub keywords: String,
    pub run: Run,
}

fn action(id: &str, group: Group, label: &str, keywords: &str, run: Run) -> Action {
    Action {
        id: id.into(),
        group,
        label: label.into(),
        detail: None,
        shortcut: None,
        keywords: keywords.into(),
        run,
    }
}

fn workbench_actions() -> Vec<Action> {
    use crate::workbench::{Command, Edge, Op, PanelId};
    let mut actions = PanelId::ALL
        .into_iter()
        .flat_map(|panel| {
            let name = panel.label();
            let docks = Edge::ALL.map(|edge| {
                (
                    format!("dock-{}", edge.label()),
                    format!("Dock {name} panel {}", edge.label()),
                    Op::Dock(edge),
                )
            });
            [
                (
                    "toggle".into(),
                    format!("Show or hide {name} panel"),
                    Op::Toggle,
                ),
                ("float".into(), format!("Float {name} panel"), Op::Float),
                ("move".into(), format!("Move {name} panel"), Op::Move),
                ("resize".into(), format!("Resize {name} panel"), Op::Resize),
                (
                    "collapse".into(),
                    format!("Collapse {name} panel"),
                    Op::Collapse,
                ),
                ("expand".into(), format!("Expand {name} panel"), Op::Expand),
                (
                    "restore".into(),
                    format!("Restore {name} panel"),
                    Op::Restore,
                ),
                ("close".into(), format!("Close {name} panel"), Op::Close),
            ]
            .into_iter()
            .chain(docks)
            .map(move |(id, label, op)| {
                action(
                    &format!("workbench-{}-{id}", name.to_lowercase()),
                    Group::Customize,
                    &label,
                    "workbench layout panel dock float move resize keyboard",
                    Run::Workbench(Command::Panel(panel, op)),
                )
            })
        })
        .collect::<Vec<_>>();
    actions.push(action(
        "workbench-reset",
        Group::Customize,
        "Reset workbench layout",
        "workbench layout panels default reset",
        Run::Workbench(Command::Reset),
    ));
    actions
}

fn detailed(mut action: Action, detail: &str) -> Action {
    action.detail = Some(detail.into());
    action
}

pub fn steer_draft(scope: &crate::commands::Scope<'_>) -> Option<Action> {
    let revision = scope.revision?;
    let session = scope.session.filter(|session| session.running)?;
    Some(action(
        "session-steer-draft",
        Group::Session,
        "Send and steer now",
        "send prompt steer",
        Run::SteerDraft {
            revision,
            session: session.id.clone(),
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gate {
    pub key: RequestKey,
    pub kind: &'static str,
    pub title: String,
    pub answers: Vec<Answer>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Owner {
    pub session_id: Option<String>,
    pub can_send_to_parent: bool,
    pub interactions: Vec<Action>,
    pub gates: Vec<Gate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Interaction {
    Error,
    Unavailable,
    Stopped,
    Active,
}

pub fn interaction_actions(state: Interaction, local: bool, busy: bool) -> Vec<Action> {
    let mut actions = Vec::new();
    if state == Interaction::Error {
        actions.push(action(
            "interaction-refresh",
            Group::Session,
            "Refresh interaction status",
            "interaction browser macos chrome refresh status",
            Run::RefreshInteraction,
        ));
    }
    if local && matches!(state, Interaction::Unavailable | Interaction::Stopped) && !busy {
        actions.push(action(
            "interaction-chrome",
            Group::Session,
            "Request Chrome control",
            "interaction browser chrome control request",
            Run::RequestChrome,
        ));
        actions.push(action(
            "interaction-macos",
            Group::Session,
            "Request macOS control",
            "interaction desktop macos control request",
            Run::RequestMacos,
        ));
    }
    actions
}

pub struct Context<'a> {
    pub page: Page,
    pub selected_session: Option<&'a str>,
    pub sessions: &'a [SessionRow],
    pub owner: Option<&'a Owner>,
    pub theme: &'a str,
    pub animations: bool,
    pub switcher_open: bool,
    pub chords: &'a dyn Fn(&str) -> Option<String>,
}

pub const THEMES: [(&str, &str, &str); 8] = [
    (
        "system",
        "System",
        "Follow the operating system appearance.",
    ),
    ("light", "Light", "Default light palette."),
    ("dark", "Dark", "Default dark palette."),
    (
        "onedark-light",
        "One Dark (light)",
        "One Light palette from the One Dark family.",
    ),
    ("onedark-dark", "One Dark", "One Dark palette."),
    ("onedark-pro", "One Dark Pro", "One Dark Pro dark palette."),
    (
        "high-contrast-light",
        "High contrast (light)",
        "Black on white with saturated accents.",
    ),
    (
        "high-contrast-dark",
        "High contrast (dark)",
        "White on black with saturated accents.",
    ),
];

const DESTINATIONS: [(&str, &str, Page, &str); 5] = [
    (
        "projects",
        "Projects",
        Page::Projects,
        "Master and member Sessions",
    ),
    (
        "sessions",
        "Sessions",
        Page::Sessions,
        "Browse and filter Sessions",
    ),
    (
        "workspaces",
        "Workspaces",
        Page::Workspaces,
        "Folders and project copies",
    ),
    ("usage", "Usage", Page::Usage, "Requests, tokens and quotas"),
    (
        "settings",
        "Settings",
        Page::Settings,
        "Machine and notification settings",
    ),
];

const SESSION_COMMANDS: &[&str] = &[
    "compact",
    "goal",
    "daybreak",
    "rename",
    "fork",
    "move",
    "undo",
    "redo",
    "terminals",
    "session-actions",
    "processes",
    "background",
    "defer",
    "sandbox",
    "variants",
    "find",
    "canvas",
    "focus-sheet",
    "timeline",
    "previous-view",
    "next-view",
    "copy",
    "export",
    "archive",
    "unarchive",
    "delete",
    "share",
    "unshare",
    "parent",
    "next-child",
    "previous-child",
    "btw",
    "btw-send",
    "suggest",
    "cd",
];
const APPROVAL_COMMANDS: [&str; 3] = ["always-ask", "approve-for-me", "auto"];
const AUTONOMY_COMMANDS: [&str; 6] = [
    "always-ask",
    "approve-for-me",
    "auto",
    "sandbox",
    "defer",
    "goal",
];
const VIEW_COMMANDS: [&str; 8] = [
    "canvas",
    "focus-sheet",
    "timeline",
    "previous-view",
    "next-view",
    "sidebar",
    "companion",
    "toggle-thinking",
];
const COMPOSER_COMMANDS: [&str; 4] = ["models", "editor", "prompt", "stash"];

fn command_group(name: &str) -> Group {
    if VIEW_COMMANDS.contains(&name) {
        Group::View
    } else if AUTONOMY_COMMANDS.contains(&name) {
        Group::Autonomy
    } else if name == "usage" {
        Group::Usage
    } else if ["models", "variants", "agents", "skills"].contains(&name) {
        Group::Model
    } else if ["diff", "workspaces", "move"].contains(&name) {
        Group::WorkspaceGit
    } else if ["connect", "mcp"].contains(&name) {
        Group::ProvidersMcp
    } else if ["settings", "keep-awake"].contains(&name) {
        Group::Settings
    } else if SESSION_COMMANDS.contains(&name) {
        Group::Session
    } else {
        Group::System
    }
}

fn current(page: Page, selected_session: Option<&str>, destination: Page) -> bool {
    page == destination
        || destination == Page::Sessions
            && selected_session.is_some()
            && matches!(page, Page::Chat | Page::Team)
}

pub fn actions(context: &Context<'_>) -> Vec<Action> {
    let owner = context.owner;
    let session = owner.and_then(|owner| owner.session_id.clone());
    let mut list: Vec<Action> = owner
        .into_iter()
        .flat_map(|owner| &owner.gates)
        .flat_map(|gate| {
            gate.answers.iter().map(move |answer| Action {
                shortcut: Some(answer.key().into()),
                ..detailed(
                    action(
                        &format!("gate-{}-{}", gate.key.id, answer.key()),
                        Group::Gate,
                        answer.label(),
                        &format!("gate pending decision permission guardrail {}", gate.title),
                        Run::Gate {
                            key: gate.key.clone(),
                            answer: *answer,
                        },
                    ),
                    &format!("{} · {}", gate.kind, gate.title),
                )
            })
        })
        .collect();
    list.extend([
        Action {
            shortcut: (context.chords)("new"),
            ..action(
                "new-chat",
                Group::Session,
                "New chat",
                "create start conversation",
                Run::NewChat,
            )
        },
        action(
            "refresh",
            Group::Session,
            "Refresh Sessions",
            "reload update list",
            Run::Refresh,
        ),
    ]);
    for (id, label, page, detail) in DESTINATIONS {
        if current(context.page, context.selected_session, page) {
            continue;
        }
        let extra = if id == "projects" {
            " master member project"
        } else {
            ""
        };
        list.push(detailed(
            action(
                &format!("go-{id}"),
                if id == "usage" {
                    Group::Usage
                } else {
                    Group::Navigation
                },
                &format!("Go to {label}"),
                &format!(
                    "go to open page destination {}{extra}",
                    label.to_lowercase()
                ),
                Run::Show(page),
            ),
            detail,
        ));
    }
    for group in rail_groups(context.sessions).groups {
        for row in group.rows {
            let directory = row.directory.as_deref().unwrap_or_default();
            list.push(detailed(
                action(
                    &format!("open-{}", row.id),
                    Group::Navigation,
                    &format!("Open {}", row.title),
                    &format!("{} {} {directory}", row.id, group.key.label()),
                    Run::OpenSession(row.id.clone()),
                ),
                &workspace_base(directory),
            ));
        }
    }
    for (id, label, description) in THEMES {
        if id == context.theme {
            continue;
        }
        list.push(detailed(
            action(
                &format!("theme-{id}"),
                Group::Customize,
                &format!("Theme: {label}"),
                "appearance color scheme dark light toggle theme customize",
                Run::Theme(id),
            ),
            description,
        ));
    }
    for command in advertised_slash_commands() {
        let name = command.name;
        if name == "new"
            || SESSION_COMMANDS.contains(&name) && session.is_none()
            || (APPROVAL_COMMANDS.contains(&name) || COMPOSER_COMMANDS.contains(&name))
                && owner.is_none()
            || name == "btw-send" && !owner.is_some_and(|owner| owner.can_send_to_parent)
        {
            continue;
        }
        let label = match name {
            "connect" => "Connect providers",
            "diff" => "Git working-tree diff",
            "remote" => "Remote connection",
            "background" => "Background blocking tools",
            "defer" => "Toggle deferred reviews",
            "sandbox" => "Toggle execution mode",
            _ => command.description,
        };
        list.push(Action {
            shortcut: (context.chords)(name),
            ..detailed(
                action(
                    &format!("command-{name}"),
                    command_group(name),
                    label,
                    &format!("{name} {}", command.aliases.join(" ")),
                    Run::Command {
                        name: if name == "themes" { "theme" } else { name },
                        session: session.clone(),
                    },
                ),
                &format!("/{name}"),
            )
        });
    }
    list.push(action(
        "branch-diff",
        Group::WorkspaceGit,
        "Branch diff",
        "git branch changes compare",
        Run::BranchDiff {
            session: session.clone(),
        },
    ));
    if let Some(session) = &session {
        for (kind, label) in [
            ("archive", "Archive Session"),
            ("unarchive", "Unarchive Session"),
            ("delete", "Delete Session"),
        ] {
            list.push(action(
                &format!("session-{kind}"),
                Group::Session,
                label,
                kind,
                Run::SessionChange {
                    kind,
                    session: session.clone(),
                },
            ));
        }
    }
    if let Some(owner) = owner {
        list.extend(owner.interactions.iter().cloned());
    }
    list.push(detailed(
        action(
            "toggle-animations",
            Group::Customize,
            if context.animations {
                "Animations: Turn off"
            } else {
                "Animations: Turn on"
            },
            "motion animation reduced customize",
            Run::ToggleAnimations,
        ),
        "Motion in this window",
    ));
    list.push(detailed(
        action(
            "toggle-switcher",
            Group::Customize,
            "Toggle Session switcher",
            "sidebar switcher sessions navigation customize",
            Run::ToggleSwitcher,
        ),
        if context.switcher_open {
            "Close the switcher"
        } else {
            "Open the switcher"
        },
    ));
    if context.page == Page::Chat {
        list.push(action(
            "toggle-companion",
            Group::Customize,
            "Toggle Session companion",
            "activity running changes context",
            Run::ToggleCompanion,
        ));
        list.push(action(
            "companion-window",
            Group::Customize,
            "Open companion window",
            "companion window float pop out",
            Run::CompanionWindow,
        ));
        list.extend(workbench_actions());
    }
    list.push(detailed(
        action(
            "machine-backend",
            Group::Settings,
            "Switch backend",
            "switch backend machine server endpoint connection mode reconnect",
            Run::Show(Page::Settings),
        ),
        "Machine & Backend",
    ));
    if context.page == Page::Chat {
        list.push(action(
            "composer-mention",
            Group::Session,
            "Mention a file or agent",
            "mention file agent reference attach",
            Run::Mention,
        ));
    }
    list.push(detailed(
        action(
            "open-screen-index",
            Group::Navigation,
            "Screen index",
            "screens index review all 135 directory",
            Run::OpenScreenIndex,
        ),
        "Review all 135 screens",
    ));
    list.push(detailed(
        action(
            "check-for-updates",
            Group::System,
            "Check for updates",
            "update upgrade version release self-update",
            Run::CheckForUpdates,
        ),
        "Check GitHub releases for a newer YCoding Desktop build",
    ));
    list
}

pub fn rank(action: &Action, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let label = action.label.to_lowercase();
    if label.starts_with(needle) {
        Some(0)
    } else if label
        .split_whitespace()
        .any(|part| part.starts_with(needle))
    {
        Some(1)
    } else if label.contains(needle) {
        Some(2)
    } else {
        format!(
            "{} {}",
            action.detail.as_deref().unwrap_or_default(),
            action.keywords
        )
        .to_lowercase()
        .contains(needle)
        .then_some(3)
    }
}

pub fn highlight(text: &str, query: &str) -> Vec<(String, bool)> {
    let lower: Vec<char> = text
        .chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect();
    let mut marked = vec![false; lower.len()];
    for term in query.split_whitespace() {
        let term: Vec<char> = term
            .trim_start_matches('/')
            .chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        if term.is_empty() {
            continue;
        }
        if let Some(start) = lower
            .windows(term.len())
            .position(|window| window == term.as_slice())
        {
            marked[start..start + term.len()].fill(true);
            continue;
        }
        let mut letters = Vec::new();
        let mut next = 0;
        for (index, character) in lower.iter().enumerate() {
            if next < term.len() && *character == term[next] {
                letters.push(index);
                next += 1;
            }
        }
        if next == term.len() {
            letters.into_iter().for_each(|index| marked[index] = true);
        }
    }
    let mut runs: Vec<(String, bool)> = Vec::new();
    for (character, hit) in text.chars().zip(marked) {
        match runs.last_mut() {
            Some((run, last)) if *last == hit => run.push(character),
            _ => runs.push((character.to_string(), hit)),
        }
    }
    runs
}

pub fn child_index(sections: &[(Group, Vec<&Action>)], active: usize) -> usize {
    let mut seen = 0;
    for (position, (_, rows)) in sections.iter().enumerate() {
        if active < seen + rows.len() {
            return position + 1 + active;
        }
        seen += rows.len();
    }
    0
}

pub fn sections<'a>(actions: &'a [Action], query: &str) -> Vec<(Group, Vec<&'a Action>)> {
    let needle = query.trim().to_lowercase();
    let mut ranked: Vec<(u8, &Action)> = actions
        .iter()
        .filter_map(|action| rank(action, &needle).map(|score| (score, action)))
        .collect();
    if !needle.is_empty() {
        ranked.sort_by_key(|(score, _)| *score);
        return if ranked.is_empty() {
            Vec::new()
        } else {
            vec![(
                Group::Results,
                ranked.into_iter().map(|(_, action)| action).collect(),
            )]
        };
    }
    Group::ORDER
        .into_iter()
        .filter_map(|group| {
            let items: Vec<_> = ranked
                .iter()
                .filter(|(_, action)| action.group == group)
                .map(|(_, action)| *action)
                .collect();
            (!items.is_empty()).then_some((group, items))
        })
        .collect()
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PaletteState {
    pub query: String,
    pub active: usize,
    open: bool,
}

impl PaletteState {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.active = 0;
    }

    pub fn key(&mut self, key: &str, count: usize) {
        if key == "Escape" {
            self.close();
            return;
        }
        if count == 0 {
            return;
        }
        self.active = match key {
            "ArrowDown" => (self.active + 1) % count,
            "ArrowUp" => (self.active + count - 1) % count,
            "Home" => 0,
            "End" => count - 1,
            _ => return,
        };
    }

    pub fn click(
        &mut self,
        actions: &[Action],
        selected: &Run,
        owner_session: Option<&str>,
    ) -> Option<Run> {
        if !self.open {
            return None;
        }
        let row = sections(actions, &self.query)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .find(|action| &action.run == selected)?;
        self.settle(&row.run, owner_session)
    }

    pub fn choose(&mut self, flat: &[&Action], owner_session: Option<&str>) -> Option<Run> {
        if !self.open {
            return None;
        }
        self.settle(&flat.get(self.active)?.run, owner_session)
    }

    fn settle(&mut self, run: &Run, owner_session: Option<&str>) -> Option<Run> {
        if run
            .session()
            .is_some_and(|session| session.is_some() && session != owner_session)
        {
            return None;
        }
        self.close();
        Some(run.clone())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionTool {
    Terminals,
    Assist,
    SideChat(String),
    MessageParent(String),
    Prediction(String),
    Generation(String),
    EditDraft,
    Undo,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Documentation,
    Intent(Box<crate::ui::Intent>),
    Palette,
    Find(String),
    Models,
    ToggleSwitcher,
    AtelierView(crate::atelier::View),
    AtelierCycle(bool),
    ToggleCompanion,
    ToggleLiveControl,
    CompanionWindow,
    Mention,
    OpenScreenIndex,
    Workbench(crate::workbench::Command),
    ToggleThinking,
    SteerDraft,
    ToggleAnimations,
    Appearance,
    Theme(&'static str),
    Stash,
    ComposeCommand(&'static str),
    Goal(String),
    SessionTool(SessionTool),
    Interaction(Run),
    Gate { key: RequestKey, answer: Answer },
    Processes,
    Panel(crate::management::Tab),
    Note(String),
    ManageSession(crate::ui::SessionManage),
    CopyTranscript,
    ConfirmQuit,
}

impl Effect {
    pub fn clears_composer(&self) -> bool {
        !matches!(
            self,
            Self::Note(_)
                | Self::Goal(_)
                | Self::ConfirmQuit
                | Self::SessionTool(_)
                | Self::Interaction(_)
                | Self::Gate { .. }
        )
    }
}

pub fn effect(run: &Run, scope: &crate::commands::Scope<'_>) -> Option<Effect> {
    use crate::ui::Intent;
    match run {
        Run::NewChat => Some(Effect::Intent(Box::new(Intent::NewChat))),
        Run::Refresh => Some(Effect::Intent(Box::new(Intent::Refresh))),
        Run::Show(page) => Some(Effect::Intent(Box::new(Intent::Show(*page)))),
        Run::OpenSession(session_id) => scope.revision.map(|revision| {
            Effect::Intent(Box::new(Intent::SelectSession {
                revision,
                session_id: session_id.clone(),
            }))
        }),
        Run::Theme(theme) => Some(Effect::Theme(theme)),
        Run::Command {
            name:
                "interrupt" | "background" | "defer" | "sandbox" | "always-ask" | "approve-for-me"
                | "auto" | "goal",
            session,
        } if session.as_deref() != scope.session.map(|row| row.id.as_str()) => None,
        Run::Command { name, .. }
            if matches!(*name, "rename" | "cd" | "daybreak") && scope.session.is_some() =>
        {
            Some(Effect::ComposeCommand(name))
        }
        Run::Command { name, .. } => crate::commands::run(name, "", scope),
        Run::SessionChange { kind, .. } => {
            crate::ui::SessionManage::parse(kind).map(Effect::ManageSession)
        }
        Run::SteerDraft { revision, session }
            if scope.revision == Some(*revision)
                && scope
                    .session
                    .is_some_and(|row| row.running && &row.id == session) =>
        {
            Some(Effect::SteerDraft)
        }
        Run::ToggleAnimations => Some(Effect::ToggleAnimations),
        Run::ToggleSwitcher => Some(Effect::ToggleSwitcher),
        Run::ToggleCompanion => Some(Effect::ToggleCompanion),
        Run::CompanionWindow => Some(Effect::CompanionWindow),
        Run::OpenScreenIndex => Some(Effect::OpenScreenIndex),
        Run::Mention => Some(Effect::Mention),
        Run::Workbench(command) => Some(Effect::Workbench(*command)),
        Run::CheckForUpdates => Some(Effect::Intent(Box::new(Intent::CheckForUpdates))),
        Run::Gate { key, answer } if scope.revision == Some(key.revision) => Some(Effect::Gate {
            key: key.clone(),
            answer: *answer,
        }),
        Run::RefreshInteraction | Run::RequestChrome | Run::RequestMacos
            if scope.revision.is_some() && scope.session.is_some() =>
        {
            Some(Effect::Interaction(run.clone()))
        }
        _ => None,
    }
}

pub fn shortcut_effect(action: &str, scope: &crate::commands::Scope<'_>) -> Option<Effect> {
    if action == "palette" {
        Some(Effect::Palette)
    } else {
        crate::commands::run(action, "", scope)
    }
}

pub fn native_actions(actions: Vec<Action>, scope: &crate::commands::Scope<'_>) -> Vec<Action> {
    let connected = crate::commands::Scope {
        revision: scope.revision.or(Some(0)),
        session: scope.session,
    };
    let mut available = actions
        .into_iter()
        .filter(|action| {
            (!matches!(
                &action.run,
                Run::Command {
                    name: "background",
                    ..
                }
            ) || scope.session.is_some_and(|row| row.running))
                && effect(&action.run, &connected).is_some()
        })
        .collect::<Vec<_>>();
    if let Some(session) = scope
        .session
        .filter(|row| row.running && scope.revision.is_some())
    {
        available.push(action(
            "session-interrupt",
            Group::Session,
            "Interrupt session",
            "stop running interrupt",
            Run::Command {
                name: "interrupt",
                session: Some(session.id.clone()),
            },
        ));
    }
    available
}
