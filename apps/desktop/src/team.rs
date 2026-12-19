use crate::ui::{Intent, Page, Read, State, Team, TeamChild, TeamShell};
use crate::workspace::{INVALID_DATA, WorkspaceError, array, field, integer, text};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const TITLE: &str = "Master-Session Team View";
pub const EMPTY: &str = "No direct subagents reported.";
pub const NO_SELECTION: &str = "Select a reported direct child to inspect it.";
pub const NO_BLOCKERS: &str = "No waiting or failed direct subagents in the loaded results.";
pub const OPEN_CHILD: &str = "Open child Session";
pub const COLUMNS: [(&str, &str); 4] = [
    ("assignment", "Assignment"),
    ("model", "Model"),
    ("elapsed", "Elapsed"),
    ("tokens", "Tokens"),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpsView {
    #[default]
    Tree,
    Subagents,
    Shells,
    Running,
}

impl OpsView {
    pub const ALL: [Self; 4] = [Self::Tree, Self::Subagents, Self::Shells, Self::Running];

    pub fn key(self) -> &'static str {
        match self {
            Self::Tree => "tree",
            Self::Subagents => "subagents",
            Self::Shells => "shells",
            Self::Running => "running",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Subagents => "Subagents",
            Self::Shells => "Shells",
            Self::Running => "Running",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpsDetail {
    Agent,
    Shell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpsJump {
    pub view: OpsView,
    pub detail: Option<OpsDetail>,
    pub machine_menu_open: bool,
}

pub fn ops_jump_for_screen(id: usize) -> Option<OpsJump> {
    match id {
        8 => Some(OpsJump {
            view: OpsView::Tree,
            detail: None,
            machine_menu_open: false,
        }),
        9 => Some(OpsJump {
            view: OpsView::Subagents,
            detail: None,
            machine_menu_open: false,
        }),
        10 => Some(OpsJump {
            view: OpsView::Shells,
            detail: None,
            machine_menu_open: false,
        }),
        11 => Some(OpsJump {
            view: OpsView::Subagents,
            detail: Some(OpsDetail::Agent),
            machine_menu_open: false,
        }),
        12 => Some(OpsJump {
            view: OpsView::Shells,
            detail: Some(OpsDetail::Shell),
            machine_menu_open: false,
        }),
        13 => Some(OpsJump {
            view: OpsView::Running,
            detail: None,
            machine_menu_open: false,
        }),
        39 => Some(OpsJump {
            view: OpsView::Tree,
            detail: None,
            machine_menu_open: true,
        }),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StateFilter {
    #[default]
    All,
    Active,
    Waiting,
    Failed,
    Completed,
}

impl StateFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Active,
        Self::Waiting,
        Self::Failed,
        Self::Completed,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Completed => "completed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All states",
            Self::Active => "Active",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
            Self::Completed => "Completed",
        }
    }

    pub fn matches_child(self, status: &str) -> bool {
        match self {
            Self::All => true,
            Self::Active => matches!(
                status,
                "running" | "starting" | "supervising" | "cancelling"
            ),
            Self::Waiting => status == "waiting",
            Self::Failed => matches!(status, "failed" | "lost"),
            Self::Completed => matches!(status, "completed" | "cancelled"),
        }
    }

    pub fn matches_shell(self, status: &str) -> bool {
        match self {
            Self::All => true,
            Self::Active => matches!(status, "running" | "starting"),
            Self::Waiting => false,
            Self::Failed => status == "failed",
            Self::Completed => !matches!(status, "running" | "starting" | "failed"),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OpsFilters {
    pub project_id: Option<String>,
    pub machine_id: Option<String>,
    pub state: StateFilter,
}

impl OpsFilters {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_active(&self) -> bool {
        self.project_id.is_some() || self.machine_id.is_some() || self.state != StateFilter::All
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemovedGroup {
    pub label: String,
    pub master_id: String,
    pub revision: u64,
    pub task_ids: Vec<String>,
    pub shell_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OpsState {
    pub view: OpsView,
    pub detail: Option<(OpsDetail, Option<String>)>,
    pub filters: OpsFilters,
    pub machine_menu_open: bool,
    pub removed_tasks: BTreeSet<String>,
    pub removed_shells: BTreeSet<String>,
    pub undo_stack: Vec<RemovedGroup>,
}

impl OpsState {
    pub fn apply_jump(&mut self, screen_id: usize, team: &Team, selected_child: Option<&str>) {
        let Some(jump) = ops_jump_for_screen(screen_id) else {
            return;
        };
        self.view = jump.view;
        self.machine_menu_open = jump.machine_menu_open;
        self.detail = match jump.detail {
            Some(OpsDetail::Agent) => {
                let id = selected_child
                    .filter(|id| team.children.iter().any(|child| child.session_id == *id))
                    .map(str::to_owned)
                    .or_else(|| {
                        team.children
                            .iter()
                            .find(|child| !self.removed_tasks.contains(&child.session_id))
                            .map(|child| child.session_id.clone())
                    });
                Some((OpsDetail::Agent, id))
            }
            Some(OpsDetail::Shell) => {
                let id = team
                    .shells
                    .iter()
                    .find(|shell| !self.removed_shells.contains(&shell.id))
                    .map(|shell| shell.id.clone());
                Some((OpsDetail::Shell, id))
            }
            None => None,
        };
    }

    pub fn remove_group(&mut self, group: RemovedGroup) {
        self.removed_tasks.extend(group.task_ids.iter().cloned());
        self.removed_shells.extend(group.shell_ids.iter().cloned());
        self.undo_stack.push(group);
    }

    pub fn latest_undo(&self, master_id: &str, revision: u64) -> Option<&RemovedGroup> {
        self.undo_stack
            .last()
            .filter(|group| group.master_id == master_id && group.revision == revision)
    }

    pub fn restore_last(&mut self, master_id: &str, revision: u64) -> Option<RemovedGroup> {
        self.latest_undo(master_id, revision)?;
        let group = self.undo_stack.pop()?;
        for id in &group.task_ids {
            self.removed_tasks.remove(id);
        }
        for id in &group.shell_ids {
            self.removed_shells.remove(id);
        }
        Some(group)
    }

    pub fn reset_for_scope(&mut self) {
        self.detail = None;
        self.removed_tasks.clear();
        self.removed_shells.clear();
        self.undo_stack.clear();
        self.machine_menu_open = false;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellRecord {
    pub id: String,
    pub owner_id: String,
    pub command: String,
    pub status: String,
    pub started_at: f64,
    pub completed_at: Option<f64>,
    pub cwd: Option<String>,
    pub shell: Option<String>,
    pub pid: Option<u64>,
    pub exit: Option<f64>,
    pub owner_agent: Option<String>,
    pub owner_title: Option<String>,
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellOutputPage {
    pub output: String,
    pub cursor: u64,
    pub size: u64,
    pub truncated: bool,
}

pub const SHELL_OUTPUT_PAGE_LIMIT: u64 = 16_384;
pub const SHELL_OUTPUT_MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShellOutputBuffer {
    pub shell_id: String,
    pub text: String,
    pub cursor: u64,
    pub size: u64,
    pub truncated: bool,
    pub dropped_prefix: bool,
    pub initialized: bool,
}

impl ShellOutputBuffer {
    pub fn reset(&mut self, shell_id: &str) {
        self.shell_id.clear();
        self.shell_id.push_str(shell_id);
        self.text.clear();
        self.cursor = 0;
        self.size = 0;
        self.truncated = false;
        self.dropped_prefix = false;
        self.initialized = false;
    }

    pub fn merge_page(&mut self, shell_id: &str, page: &ShellOutputPage) -> bool {
        if page.cursor > page.size {
            return false;
        }
        if self.shell_id != shell_id {
            self.reset(shell_id);
        }
        if self.initialized {
            if page.cursor < self.cursor {
                return false;
            }
            if page.cursor == self.cursor {
                let changed = self.size != page.size || self.truncated != page.truncated;
                self.size = page.size;
                self.truncated = page.truncated;
                return changed;
            }
            self.text.push_str(&page.output);
        } else {
            self.text.push_str(&page.output);
            self.initialized = true;
        }
        if self.text.len() > SHELL_OUTPUT_MAX_BYTES {
            let mut start = self.text.len() - SHELL_OUTPUT_MAX_BYTES;
            while start < self.text.len() && !self.text.is_char_boundary(start) {
                start += 1;
            }
            self.text.drain(..start);
            self.dropped_prefix = true;
        }
        self.cursor = page.cursor;
        self.size = page.size;
        self.truncated = page.truncated;
        true
    }
}

pub fn shell_record_for<'a>(records: &'a [ShellRecord], shell_id: &str) -> Option<&'a ShellRecord> {
    records.iter().find(|record| record.id == shell_id)
}

pub fn subagent_message_id(child_id: &str, seq: u64) -> String {
    format!("steer-{child_id}-{seq}")
}

pub(crate) fn parse_shell_record(item: &Value) -> Result<ShellRecord, WorkspaceError> {
    let opt_str = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(ShellRecord {
        id: text(item, "id")?.to_owned(),
        owner_id: text(item, "ownerID")?.to_owned(),
        command: text(item, "command")?.to_owned(),
        status: text(item, "status")?.to_owned(),
        started_at: item
            .get("startedAt")
            .and_then(Value::as_f64)
            .ok_or(INVALID_DATA)?,
        completed_at: item.get("completedAt").and_then(Value::as_f64),
        cwd: opt_str("cwd"),
        shell: opt_str("shell"),
        pid: item.get("pid").and_then(Value::as_u64),
        exit: item.get("exit").and_then(Value::as_f64),
        owner_agent: opt_str("ownerAgent"),
        owner_title: opt_str("ownerTitle"),
        project_id: opt_str("projectID"),
    })
}

pub(crate) fn parse_shell_output(data: &Value) -> Result<ShellOutputPage, WorkspaceError> {
    Ok(ShellOutputPage {
        output: text(data, "output")?.to_owned(),
        cursor: integer(data, "cursor")?,
        size: integer(data, "size")?,
        truncated: data
            .get("truncated")
            .and_then(Value::as_bool)
            .ok_or(INVALID_DATA)?,
    })
}

pub fn shell_pid_matches(shell: &TeamShell, expected_pid: Option<u64>) -> bool {
    expected_pid.is_none_or(|expected| shell.pid == Some(expected))
}

pub fn shell_owner_label(team: &Team, master_title: Option<&str>, owner_id: &str) -> String {
    if owner_id == team.session_id {
        return master_title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("Master Session")
            .to_owned();
    }
    if let Some(child) = team
        .children
        .iter()
        .find(|child| child.session_id == owner_id)
    {
        let agent_name = agent(child);
        if !child.title.trim().is_empty() {
            return format!("{agent_name} · {}", child.title);
        }
        return agent_name.to_owned();
    }
    owner_id.to_owned()
}

pub fn is_child_active(status: &str) -> bool {
    matches!(
        status,
        "running" | "starting" | "supervising" | "waiting" | "cancelling"
    )
}

pub fn is_shell_running(status: &str) -> bool {
    matches!(status, "running" | "starting")
}

pub fn filter_children<'a>(
    team: &'a Team,
    ops: &OpsState,
    project_sessions: Option<&BTreeSet<String>>,
    active_machine_id: Option<&str>,
) -> Vec<&'a TeamChild> {
    team.children
        .iter()
        .filter(|child| {
            if ops.removed_tasks.contains(&child.session_id) {
                return false;
            }
            if !ops.filters.state.matches_child(&child.status) {
                return false;
            }
            if let Some(machine_filter) = ops.filters.machine_id.as_deref()
                && active_machine_id.is_some_and(|active| active != machine_filter)
            {
                return false;
            }
            if let Some(members) = project_sessions
                && !members.contains(&child.session_id)
                && !members.contains(&team.session_id)
            {
                return false;
            }
            true
        })
        .collect()
}

pub fn filter_shells<'a>(
    team: &'a Team,
    ops: &OpsState,
    project_sessions: Option<&BTreeSet<String>>,
    active_machine_id: Option<&str>,
) -> Vec<&'a TeamShell> {
    team.shells
        .iter()
        .filter(|shell| {
            if ops.removed_shells.contains(&shell.id) {
                return false;
            }
            if !ops.filters.state.matches_shell(&shell.status) {
                return false;
            }
            if let Some(machine_filter) = ops.filters.machine_id.as_deref()
                && active_machine_id.is_some_and(|active| active != machine_filter)
            {
                return false;
            }
            if let Some(members) = project_sessions
                && !members.contains(&shell.owner_session_id)
            {
                return false;
            }
            true
        })
        .collect()
}

pub struct TeamTree<'a> {
    pub root_shells: Vec<&'a TeamShell>,
    pub nodes: Vec<(&'a TeamChild, Vec<&'a TeamShell>)>,
}

pub fn build_team_tree<'a>(
    team: &'a Team,
    ops: &OpsState,
    project_sessions: Option<&BTreeSet<String>>,
    active_machine_id: Option<&str>,
) -> TeamTree<'a> {
    let matching_children: BTreeSet<&str> =
        filter_children(team, ops, project_sessions, active_machine_id)
            .into_iter()
            .map(|child| child.session_id.as_str())
            .collect();
    let matching_shells = filter_shells(team, ops, project_sessions, active_machine_id);
    let mut nodes = Vec::new();
    for child in &team.children {
        if ops.removed_tasks.contains(&child.session_id) {
            continue;
        }
        let owned: Vec<&TeamShell> = matching_shells
            .iter()
            .copied()
            .filter(|shell| shell.owner_session_id == child.session_id)
            .collect();
        if matching_children.contains(child.session_id.as_str()) || !owned.is_empty() {
            nodes.push((child, owned));
        }
    }
    let child_ids: BTreeSet<&str> = team
        .children
        .iter()
        .map(|child| child.session_id.as_str())
        .collect();
    let root_shells: Vec<&TeamShell> = matching_shells
        .into_iter()
        .filter(|shell| {
            shell.owner_session_id == team.session_id
                || !child_ids.contains(shell.owner_session_id.as_str())
        })
        .collect();
    TeamTree { root_shells, nodes }
}

pub fn running_groups<'a>(
    team: &'a Team,
    ops: &OpsState,
) -> (Vec<&'a TeamChild>, Vec<&'a TeamShell>) {
    let active_children = team
        .children
        .iter()
        .filter(|child| {
            !ops.removed_tasks.contains(&child.session_id) && is_child_active(&child.status)
        })
        .collect();
    let active_shells = team
        .shells
        .iter()
        .filter(|shell| !ops.removed_shells.contains(&shell.id) && is_shell_running(&shell.status))
        .collect();
    (active_children, active_shells)
}

pub fn collect_owned_subtree(team: &Team, root_task_id: &str) -> (Vec<String>, Vec<String>) {
    if root_task_id.trim().is_empty()
        || !team
            .children
            .iter()
            .any(|child| child.session_id == root_task_id)
    {
        return (Vec::new(), Vec::new());
    }
    let shell_ids = team
        .shells
        .iter()
        .filter(|shell| shell.owner_session_id == root_task_id)
        .map(|shell| shell.id.clone())
        .collect();
    (vec![root_task_id.to_owned()], shell_ids)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Layout {
    #[default]
    Table,
    Grid,
}

impl Layout {
    pub const ALL: [Self; 2] = [Self::Table, Self::Grid];

    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Grid => "Grid",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamView {
    pub layout: Layout,
    selected: BTreeMap<String, String>,
}

impl TeamView {
    pub fn select(&mut self, team: &Team, child: &str) -> bool {
        if !children(team).any(|item| item.session_id == child) {
            return false;
        }
        self.selected
            .insert(team.session_id.clone(), child.to_owned());
        true
    }

    pub fn selected<'a>(&self, team: &'a Team) -> Option<&'a TeamChild> {
        let chosen = self.selected.get(&team.session_id);
        children(team)
            .find(|item| Some(&item.session_id) == chosen)
            .or_else(|| children(team).next())
    }

    pub fn key(&mut self, team: &Team, key: &str, columns: usize) -> bool {
        let list: Vec<_> = children(team).collect();
        if list.is_empty() {
            return false;
        }
        let current = self
            .selected(team)
            .and_then(|child| {
                list.iter()
                    .position(|item| item.session_id == child.session_id)
            })
            .unwrap_or_default();
        let step = if self.layout == Layout::Grid {
            columns.max(1)
        } else {
            1
        };
        let last = list.len() - 1;
        let next = match (key, self.layout) {
            ("ArrowDown", _) => (current + step).min(last),
            ("ArrowUp", _) => current.saturating_sub(step),
            ("ArrowRight", Layout::Grid) => (current + 1).min(last),
            ("ArrowLeft", Layout::Grid) => current.saturating_sub(1),
            ("Home", _) => 0,
            ("End", _) => last,
            _ => return false,
        };
        let id = list[next].session_id.clone();
        self.select(team, &id)
    }
}

pub(crate) fn current(state: &State) -> Option<(&Team, u64)> {
    if state.page != Page::Team {
        return None;
    }
    let revision = state.connection.revision()?;
    let master = &state.chat.session.as_ref()?.id;
    let team = crate::view::visible(&state.team, Some(revision))?;
    (&team.session_id == master).then_some((team, revision))
}

pub(crate) fn open_child(team: &Team, revision: u64, child: &TeamChild) -> Intent {
    Intent::OpenTeamChild {
        revision,
        master_id: team.session_id.clone(),
        child_id: child.session_id.clone(),
    }
}

pub(crate) fn append(team: &mut Team, mut page: Team) {
    team.paging = Read::Ready(());
    if page.next.is_some() && page.next == team.next {
        team.paging =
            Read::Failed("The backend repeated the same page cursor. Refresh Team.".into());
        page.next = None;
    }
    team.total = page.total;
    team.active = page.active;
    team.next = page.next;
    team.unattributed_shells = page.unattributed_shells;
    if page.costs_error.is_some() {
        team.costs_error = page.costs_error;
    }
    for child in page.children {
        if let Some(prior) = team
            .children
            .iter_mut()
            .find(|row| row.session_id == child.session_id)
        {
            *prior = child;
        } else {
            team.children.push(child);
        }
    }
    for shell in page.shells {
        if let Some(prior) = team.shells.iter_mut().find(|row| row.id == shell.id) {
            *prior = shell;
        } else {
            team.shells.push(shell);
        }
    }
}

pub(crate) fn costs(data: &Value, ids: &[&str]) -> Result<BTreeMap<String, u64>, WorkspaceError> {
    let mut result = BTreeMap::new();
    for row in array(field(data, "tasks")?)? {
        let session = text(row, "sessionID")?;
        if !ids.contains(&session) {
            return Err(INVALID_DATA);
        }
        let tokens = field(field(row, "total")?, "tokens")?;
        let cache = field(tokens, "cache")?;
        let total = [
            integer(tokens, "input")?,
            integer(tokens, "output")?,
            integer(tokens, "reasoning")?,
            integer(cache, "read")?,
            integer(cache, "write")?,
        ]
        .into_iter()
        .try_fold(0u64, u64::checked_add)
        .ok_or(INVALID_DATA)?;
        if result.insert(session.to_owned(), total).is_some() {
            return Err(INVALID_DATA);
        }
    }
    Ok(result)
}

pub fn children(team: &Team) -> impl Iterator<Item = &TeamChild> + Clone {
    team.children.iter()
}

pub fn summary(team: Option<&Team>) -> String {
    match team {
        Some(team) => format!(
            "{} loaded of {} reported direct subagents · {} active",
            count(team.children.len() as u64),
            count(team.total),
            count(team.active)
        ),
        None => "0 loaded · Subagent total not provided · Active count not provided".into(),
    }
}

pub fn blockers(team: &Team) -> Vec<&TeamChild> {
    children(team)
        .filter(|child| matches!(child.status.as_str(), "waiting" | "failed" | "lost"))
        .collect()
}

pub fn blocker_text(child: &TeamChild) -> &str {
    child
        .question
        .as_deref()
        .or(child.progress.as_deref())
        .unwrap_or(&child.title)
}

pub fn agent(child: &TeamChild) -> &str {
    child.agent.as_deref().unwrap_or("Agent not recorded")
}

pub fn state_label(state: &str) -> String {
    let mut chars = state.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

pub fn model(child: &TeamChild) -> String {
    match (&child.provider, &child.model) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        (None, Some(model)) => model.clone(),
        _ => "Model not recorded".into(),
    }
}

pub fn effort(child: &TeamChild) -> Option<String> {
    let parts: Vec<&str> = [child.variant.as_deref(), child.profile.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn elapsed(child: &TeamChild, now: u64) -> String {
    let Some(created) = child.created else {
        return "Elapsed time not recorded".into();
    };
    let settled = matches!(
        child.status.as_str(),
        "completed" | "failed" | "cancelled" | "lost"
    );
    let end = if settled {
        child.updated.unwrap_or(created)
    } else {
        now
    };
    duration(end.saturating_sub(created))
}

pub fn blockers_label(count: usize) -> String {
    format!("Blockers and escalations · {}", self::count(count as u64))
}

pub fn duration(ms: u64) -> String {
    if ms == 0 {
        return "0 ms".into();
    }
    if ms < 1_000 {
        return format!("{ms} ms");
    }
    if ms < 60_000 {
        let hundredths = (ms + 5) / 10;
        let whole = hundredths / 100;
        let fraction = hundredths % 100;
        return if fraction == 0 {
            format!("{whole} s")
        } else if fraction.is_multiple_of(10) {
            format!("{whole}.{} s", fraction / 10)
        } else {
            format!("{whole}.{fraction:02} s")
        };
    }
    if ms < 3_600_000 {
        return format!("{}m {}s", ms / 60_000, (ms % 60_000 + 500) / 1_000);
    }
    if ms < 86_400_000 {
        return format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000);
    }
    format!("{}d {}h", ms / 86_400_000, ms % 86_400_000 / 3_600_000)
}

pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn tokens(child: &TeamChild) -> Option<String> {
    child
        .tokens
        .map(|value| format!("{} tokens", crate::companion::compact(value)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub assignment: String,
    pub model: String,
    pub effort: Option<String>,
    pub elapsed: String,
    pub tokens: Option<String>,
}

pub fn row(child: &TeamChild, now: u64) -> Row {
    Row {
        assignment: child.title.clone(),
        model: model(child),
        effort: effort(child),
        elapsed: elapsed(child, now),
        tokens: tokens(child),
    }
}

pub fn detail(
    master_title: Option<&str>,
    child: &TeamChild,
    now: u64,
) -> Vec<(&'static str, String)> {
    let mut detail = vec![
        (
            "Lineage",
            format!(
                "{} › {}",
                master_title
                    .filter(|title| !title.is_empty())
                    .unwrap_or("Master Session"),
                child.title
            ),
        ),
        ("Agent", agent(child).to_owned()),
        ("State", state_label(&child.status)),
        ("Assignment", child.title.clone()),
        ("Model", model(child)),
    ];
    detail.extend(effort(child).map(|effort| ("Effort / Profile", effort)));
    detail.push(("Elapsed", elapsed(child, now)));
    detail.extend(tokens(child).map(|tokens| ("Tokens", tokens)));
    detail.push((
        "Latest progress",
        child
            .progress
            .clone()
            .unwrap_or_else(|| "Progress not reported".into()),
    ));
    detail.push(("Pending requests", pending(child)));
    detail
}

fn pending(child: &TeamChild) -> String {
    match (child.status.as_str(), &child.question) {
        ("waiting", Some(question)) => question.clone(),
        ("waiting", None) => "Waiting; no question was reported for this child.".into(),
        _ => "No pending question reported.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(id: &str, status: &str) -> TeamChild {
        TeamChild {
            session_id: id.into(),
            title: format!("Task {id}"),
            status: status.into(),
            agent: Some("explore".into()),
            model: Some("gpt-5".into()),
            provider: Some("openai".into()),
            created: Some(1_000),
            updated: Some(3_500),
            ..TeamChild::default()
        }
    }

    fn team() -> Team {
        Team {
            session_id: "ses_master".into(),
            total: 1200,
            active: 2,
            children: vec![
                child("ses_a", "running"),
                child("ses_b", "waiting"),
                child("ses_c", "completed"),
                child("ses_d", "failed"),
            ],
            ..Team::default()
        }
    }

    #[test]
    fn table_and_grid_share_one_selection_per_session() {
        let team = team();
        let mut view = TeamView::default();
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_a");
        assert!(view.key(&team, "ArrowDown", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_b");
        view.layout = Layout::Grid;
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_b");
        assert!(view.key(&team, "ArrowDown", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_d");
        assert!(view.key(&team, "ArrowLeft", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_c");
        assert!(view.key(&team, "Home", 2));
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_a");
        assert!(!view.key(&team, "Enter", 2));
        view.layout = Layout::Table;
        assert!(view.key(&team, "End", 2));
        assert!(!view.key(&team, "ArrowRight", 2));
        assert!(!view.select(&team, "ses_missing"));
        assert_eq!(
            open_child(&team, 4, view.selected(&team).unwrap()),
            Intent::OpenTeamChild {
                revision: 4,
                master_id: "ses_master".into(),
                child_id: "ses_d".into()
            }
        );
        let other = Team {
            session_id: "ses_other".into(),
            children: vec![child("ses_x", "running"), child("ses_d", "running")],
            ..Team::default()
        };
        assert_eq!(view.selected(&other).unwrap().session_id, "ses_x");
        assert_eq!(view.selected(&team).unwrap().session_id, "ses_d");
        assert!(!view.key(&Team::default(), "ArrowDown", 1));
    }

    #[test]
    fn summary_blockers_and_detail_match_reported_fields() {
        let team = team();
        assert_eq!(
            summary(Some(&team)),
            "4 loaded of 1,200 reported direct subagents · 2 active"
        );
        assert_eq!(
            summary(None),
            "0 loaded · Subagent total not provided · Active count not provided"
        );
        let blocked: Vec<_> = blockers(&team)
            .iter()
            .map(|child| child.session_id.as_str())
            .collect();
        assert_eq!(blocked, vec!["ses_b", "ses_d"]);
        let mut waiting = team.children[1].clone();
        assert_eq!(blocker_text(&waiting), "Task ses_b");
        waiting.question = Some("Which branch?".into());
        waiting.variant = Some("high".into());
        assert_eq!(blocker_text(&waiting), "Which branch?");
        let detail = detail(Some("Refactor pagination"), &waiting, 61_400);
        assert_eq!(
            detail[0],
            ("Lineage", "Refactor pagination › Task ses_b".into())
        );
        assert_eq!(detail[3].0, "Assignment");
        assert_eq!(detail[2], ("State", "Waiting".into()));
        assert_eq!(detail[4], ("Model", "openai/gpt-5".into()));
        assert_eq!(detail[5], ("Effort / Profile", "high".into()));
        assert_eq!(detail[6], ("Elapsed", "1m 0s".into()));
        assert_eq!(
            detail[7],
            ("Latest progress", "Progress not reported".into())
        );
        assert_eq!(detail[8].1, "Which branch?");
        assert!(
            detail
                .iter()
                .all(|(_, value)| !value.contains("ses_master")),
            "the inspector names Sessions by title, never by identifier: {detail:?}"
        );
        assert_eq!(
            super::detail(None, &waiting, 61_400)[0],
            ("Lineage", "Master Session › Task ses_b".into())
        );
        assert!(
            detail.iter().all(|(label, _)| !label.contains("Tokens")),
            "an unreported token count leaves no label behind: {detail:?}"
        );
        let settled = super::detail(None, &team.children[2], 99_999);
        assert!(
            settled
                .iter()
                .all(|(label, _)| *label != "Effort / Profile"),
            "an unreported effort leaves no label behind: {settled:?}"
        );
        assert_eq!(
            row(&team.children[2], 99_999),
            Row {
                assignment: "Task ses_c".into(),
                model: "openai/gpt-5".into(),
                effort: None,
                elapsed: "2.5 s".into(),
                tokens: None,
            }
        );
        assert_eq!(pending(&team.children[0]), "No pending question reported.");
        assert_eq!(
            pending(&team.children[1]),
            "Waiting; no question was reported for this child."
        );
    }

    #[test]
    fn team_controls_use_the_web_wording() {
        assert_eq!(blockers_label(0), "Blockers and escalations · 0");
        assert_eq!(blockers_label(1_200), "Blockers and escalations · 1,200");
        assert_eq!(OPEN_CHILD, "Open child Session");
    }

    #[test]
    fn durations_follow_the_bun_format() {
        assert_eq!(duration(0), "0 ms");
        assert_eq!(duration(12), "12 ms");
        assert_eq!(duration(1_000), "1 s");
        assert_eq!(duration(1_234), "1.23 s");
        assert_eq!(duration(1_500), "1.5 s");
        assert_eq!(duration(125_400), "2m 5s");
        assert_eq!(duration(3_725_000), "1h 2m");
        assert_eq!(duration(90_061_000), "1d 1h");
        assert_eq!(count(0), "0");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn team_pages_update_overlapping_children_and_keep_reported_costs() {
        let data = serde_json::json!({"tasks":[{"sessionID":"ses_second","total":{"tokens":{"input":1000,"output":200,"reasoning":80,"cache":{"read":18,"write":2}}}}]});
        let counts = costs(&data, &["ses_second", "ses_third"]).unwrap();
        assert_eq!(counts.get("ses_second"), Some(&1300));
        assert_eq!(counts.get("ses_third"), None);
        assert!(costs(&data, &["ses_other_team"]).is_err());

        let mut team = Team {
            session_id: "ses_master".into(),
            next: Some("team-next".into()),
            children: vec![
                child("ses_first", "running"),
                child("ses_second", "running"),
            ],
            ..Default::default()
        };
        let mut second = child("ses_second", "completed");
        second.tokens = Some(counts["ses_second"]);
        let page = Team {
            session_id: team.session_id.clone(),
            total: 3,
            active: 1,
            children: vec![second, child("ses_third", "completed")],
            ..Default::default()
        };
        append(&mut team, page);
        assert_eq!(
            summary(Some(&team)),
            "3 loaded of 3 reported direct subagents · 1 active"
        );
        assert_eq!(team.next, None);
        assert_eq!(
            row(&team.children[1], 9_000).tokens.as_deref(),
            Some("1.3K tokens")
        );
        assert_eq!(row(&team.children[2], 9_000).tokens, None);
    }

    #[test]
    fn ops_jump_maps_08_through_13_and_39_distinctly() {
        assert_eq!(
            ops_jump_for_screen(8),
            Some(OpsJump {
                view: OpsView::Tree,
                detail: None,
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(9),
            Some(OpsJump {
                view: OpsView::Subagents,
                detail: None,
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(10),
            Some(OpsJump {
                view: OpsView::Shells,
                detail: None,
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(11),
            Some(OpsJump {
                view: OpsView::Subagents,
                detail: Some(OpsDetail::Agent),
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(12),
            Some(OpsJump {
                view: OpsView::Shells,
                detail: Some(OpsDetail::Shell),
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(13),
            Some(OpsJump {
                view: OpsView::Running,
                detail: None,
                machine_menu_open: false,
            })
        );
        assert_eq!(
            ops_jump_for_screen(39),
            Some(OpsJump {
                view: OpsView::Tree,
                detail: None,
                machine_menu_open: true,
            })
        );
        assert_eq!(ops_jump_for_screen(7), None);
        assert_eq!(ops_jump_for_screen(82), None);
    }

    #[test]
    fn ops_state_filters_tree_running_and_scoped_undo() {
        let mut team = team();
        team.shells = vec![
            TeamShell {
                id: "sh_root".into(),
                owner_session_id: "ses_master".into(),
                status: "running".into(),
                directory: "/repo".into(),
                pid: Some(42),
            },
            TeamShell {
                id: "sh_child".into(),
                owner_session_id: "ses_c".into(),
                status: "running".into(),
                directory: "/repo".into(),
                pid: Some(99),
            },
        ];
        let mut ops = OpsState::default();
        ops.apply_jump(11, &team, Some("ses_b"));
        assert_eq!(ops.view, OpsView::Subagents);
        assert_eq!(ops.detail, Some((OpsDetail::Agent, Some("ses_b".into()))));

        ops.apply_jump(12, &team, None);
        assert_eq!(ops.view, OpsView::Shells);
        assert_eq!(ops.detail, Some((OpsDetail::Shell, Some("sh_root".into()))));

        ops.filters.state = StateFilter::Active;
        let tree = build_team_tree(&team, &ops, None, Some("dev_1"));
        assert_eq!(tree.root_shells.len(), 1);
        assert!(
            tree.nodes
                .iter()
                .any(|(c, shells)| c.session_id == "ses_c" && shells.len() == 1)
        );

        let (active_children, active_shells) = running_groups(&team, &ops);
        assert_eq!(active_children.len(), 2);
        assert_eq!(active_shells.len(), 2);

        ops.filters.state = StateFilter::All;
        ops.filters.machine_id = Some("dev_other".into());
        assert!(filter_children(&team, &ops, None, Some("dev_1")).is_empty());
        assert!(filter_shells(&team, &ops, None, Some("dev_1")).is_empty());

        ops.filters.clear();
        ops.remove_group(RemovedGroup {
            label: "Task ses_c".into(),
            master_id: "ses_master".into(),
            revision: 7,
            task_ids: vec!["ses_c".into()],
            shell_ids: vec!["sh_child".into()],
        });
        assert!(ops.restore_last("ses_other", 7).is_none());
        assert!(ops.restore_last("ses_master", 8).is_none());
        assert!(ops.restore_last("ses_master", 7).is_some());
        assert!(!ops.removed_tasks.contains("ses_c"));
        assert!(!ops.removed_shells.contains("sh_child"));

        assert_eq!(collect_owned_subtree(&team, ""), (vec![], vec![]));
        assert_eq!(
            collect_owned_subtree(&team, "ses_c"),
            (vec!["ses_c".into()], vec!["sh_child".into()])
        );
        assert!(shell_pid_matches(&team.shells[0], Some(42)));
        assert!(!shell_pid_matches(&team.shells[0], Some(43)));
    }

    #[test]
    fn shell_record_and_output_parsers_match_wire_contract() {
        let record = parse_shell_record(&serde_json::json!({
            "id": "sh_1234",
            "ownerID": "ses_master",
            "command": "bun test",
            "status": "exited",
            "startedAt": 100.0,
            "completedAt": 250.0,
            "cwd": "/repo",
            "shell": "/bin/zsh",
            "pid": 4242,
            "exit": 0.0,
            "ownerAgent": "lead",
            "ownerTitle": "Lead session",
            "projectID": "cgrp_1"
        }))
        .unwrap();
        assert_eq!(record.id, "sh_1234");
        assert_eq!(record.pid, Some(4242));
        assert_eq!(record.project_id.as_deref(), Some("cgrp_1"));

        let page = parse_shell_output(&serde_json::json!({
            "output": "ok\n",
            "cursor": 3,
            "size": 3,
            "truncated": false
        }))
        .unwrap();
        assert_eq!(page.output, "ok\n");
        assert_eq!(page.cursor, 3);
        assert!(!page.truncated);
    }

    #[test]
    fn shell_output_buffer_orders_guards_stale_and_bounds_utf8() {
        let mut buf = ShellOutputBuffer::default();
        let first = ShellOutputPage {
            output: "hello ".into(),
            cursor: 6,
            size: 11,
            truncated: true,
        };
        assert!(buf.merge_page("sh_1", &first));
        assert_eq!(buf.text, "hello ");
        assert_eq!(buf.cursor, 6);

        assert!(!buf.merge_page("sh_1", &first));
        assert_eq!(buf.text, "hello ");

        let stale = ShellOutputPage {
            output: "old".into(),
            cursor: 3,
            size: 11,
            truncated: true,
        };
        assert!(!buf.merge_page("sh_1", &stale));
        assert_eq!(buf.cursor, 6);

        let second = ShellOutputPage {
            output: "world".into(),
            cursor: 11,
            size: 11,
            truncated: false,
        };
        assert!(buf.merge_page("sh_1", &second));
        assert_eq!(buf.text, "hello world");
        assert_eq!(buf.cursor, 11);
        assert!(!buf.truncated);

        let oversized = ShellOutputPage {
            output: "é".repeat(SHELL_OUTPUT_MAX_BYTES),
            cursor: (SHELL_OUTPUT_MAX_BYTES * 2) as u64,
            size: (SHELL_OUTPUT_MAX_BYTES * 2) as u64,
            truncated: false,
        };
        assert!(buf.merge_page("sh_2", &oversized));
        assert_eq!(buf.shell_id, "sh_2");
        assert!(buf.dropped_prefix);
        assert!(buf.text.len() <= SHELL_OUTPUT_MAX_BYTES);
    }
}
