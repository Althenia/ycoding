use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::team::ShellRecord;
use crate::ui::{ProjectGroup, State};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectTaskAction {
    Stop,
    Restart,
    Remove,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectSubagent {
    pub root_id: String,
    pub session_id: String,
    pub run: u64,
    pub title: String,
    pub state: String,
    pub started_at: Option<u64>,
    pub updated: Option<u64>,
    pub agent: Option<String>,
    pub model: Option<String>,
}

impl ProjectSubagent {
    pub fn is_running(&self) -> bool {
        matches!(
            self.state.as_str(),
            "starting" | "running" | "waiting" | "supervising"
        )
    }

    pub fn is_cancelling(&self) -> bool {
        self.state == "cancelling"
    }

    pub fn stamp(&self) -> StoppedTarget {
        StoppedTarget::Task {
            root_id: self.root_id.clone(),
            session_id: self.session_id.clone(),
            run: self.run,
            started_at: self.started_at,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FamilyWork {
    pub root_id: String,
    pub tasks: Vec<ProjectSubagent>,
    pub shells: Vec<ShellRecord>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectWork {
    pub families: Vec<FamilyWork>,
    pub shortened: bool,
    pub running_partial: bool,
}

impl ProjectWork {
    pub fn running_tasks(&self) -> usize {
        self.families
            .iter()
            .flat_map(|family| &family.tasks)
            .filter(|task| task.is_running())
            .count()
    }

    pub fn running_shells(&self) -> usize {
        self.families
            .iter()
            .flat_map(|family| &family.shells)
            .filter(|shell| crate::team::is_shell_running(&shell.status))
            .count()
    }

    pub fn running_count(&self) -> usize {
        self.running_tasks() + self.running_shells()
    }

    pub fn running_label(&self) -> String {
        format!(
            "{} running",
            crate::team::count_label(self.running_count(), self.running_partial)
        )
    }

    pub fn total_tasks(&self) -> usize {
        self.families.iter().map(|family| family.tasks.len()).sum()
    }

    pub fn total_shells(&self) -> usize {
        self.families.iter().map(|family| family.shells.len()).sum()
    }

    pub fn has_cancelling(&self) -> bool {
        self.families
            .iter()
            .flat_map(|family| &family.tasks)
            .any(ProjectSubagent::is_cancelling)
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum StoppedTarget {
    Task {
        root_id: String,
        session_id: String,
        run: u64,
        started_at: Option<u64>,
    },
    Shell {
        root_id: String,
        shell_id: String,
        owner_id: String,
        started_at: Option<u64>,
    },
}

pub fn preferred_team_root(group: &ProjectGroup, work: Option<&ProjectWork>) -> String {
    if let Some(work) = work {
        if let Some(family) = work.families.iter().find(|family| {
            family.tasks.iter().any(ProjectSubagent::is_running)
                || family
                    .shells
                    .iter()
                    .any(|shell| crate::team::is_shell_running(&shell.status))
        }) {
            return family.root_id.clone();
        }
        if let Some(family) = work
            .families
            .iter()
            .find(|family| !family.tasks.is_empty() || !family.shells.is_empty())
        {
            return family.root_id.clone();
        }
    }
    group.master.session_id.clone()
}

pub fn shell_stamp(root_id: &str, shell: &ShellRecord) -> StoppedTarget {
    StoppedTarget::Shell {
        root_id: root_id.to_owned(),
        shell_id: shell.id.clone(),
        owner_id: shell.owner_id.clone(),
        started_at: shell
            .started_at
            .is_finite()
            .then_some(shell.started_at as u64),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlannedTarget {
    Task {
        root_id: String,
        session_id: String,
        run: u64,
        stamp: StoppedTarget,
        stopped_at: Option<u64>,
    },
    Shell {
        root_id: String,
        shell_id: String,
        stamp: StoppedTarget,
    },
}

impl PlannedTarget {
    pub fn stamp(&self) -> &StoppedTarget {
        match self {
            Self::Task { stamp, .. } | Self::Shell { stamp, .. } => stamp,
        }
    }
}

pub fn parse_roster_roots(
    detail: &Value,
    expected_id: &str,
    expected_revision: u64,
) -> Result<Vec<String>, String> {
    let id = detail
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "Project membership could not be read.".to_owned())?;
    let revision = detail.get("revision").and_then(Value::as_u64);
    if id != expected_id || revision != Some(expected_revision) {
        return Err("Project membership changed. Refresh before trying again.".to_owned());
    }
    let master = detail
        .get("master")
        .and_then(|master| master.get("sessionID"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Project membership could not be read.".to_owned())?;
    let members = detail
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| "Project membership could not be read.".to_owned())?;
    let mut roots = Vec::with_capacity(1 + members.len());
    let mut seen = BTreeSet::new();
    seen.insert(master.to_owned());
    roots.push(master.to_owned());
    for member in members {
        let session_id = member
            .get("sessionID")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "Project membership could not be read.".to_owned())?;
        if !seen.insert(session_id.to_owned()) {
            return Err("Project membership contains duplicate root Sessions.".to_owned());
        }
        roots.push(session_id.to_owned());
    }
    Ok(roots)
}

pub fn roster_roots(group: &ProjectGroup) -> Result<Vec<String>, String> {
    let mut roots = Vec::with_capacity(1 + group.members.len());
    let mut seen = BTreeSet::new();
    if group.master.session_id.is_empty() {
        return Err("Project membership is missing the Master Session ID.".to_owned());
    }
    seen.insert(group.master.session_id.clone());
    roots.push(group.master.session_id.clone());
    for member in &group.members {
        if member.session_id.is_empty() || !seen.insert(member.session_id.clone()) {
            return Err("Project membership contains duplicate root Sessions.".to_owned());
        }
        roots.push(member.session_id.clone());
    }
    Ok(roots)
}

pub fn parse_subagent_row(row: &Value, root_id: &str) -> Result<ProjectSubagent, String> {
    let parent_id = row
        .get("parentID")
        .and_then(Value::as_str)
        .ok_or_else(|| "Project subagent list is unreadable.".to_owned())?;
    if parent_id != root_id {
        return Err("Project subagent list returned a child for another root.".to_owned());
    }
    let session_id = row
        .get("sessionID")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Project subagent list is unreadable.".to_owned())?
        .to_owned();
    let title = row
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let state = row
        .get("state")
        .and_then(Value::as_str)
        .filter(|state| !state.is_empty())
        .ok_or_else(|| "Project subagent list is unreadable.".to_owned())?
        .to_owned();
    let started_at = row
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(Value::as_u64);
    let updated = row
        .get("time")
        .and_then(|time| time.get("updated"))
        .and_then(Value::as_u64);
    let agent = row.get("agent").and_then(Value::as_str).map(str::to_owned);
    let model = row
        .get("model")
        .and_then(|model| model.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(ProjectSubagent {
        root_id: root_id.to_owned(),
        session_id,
        run: crate::workspace::task_run(row)
            .ok_or_else(|| "Task run changed. Refresh the Project before acting.".to_owned())?,
        title,
        state,
        started_at,
        updated,
        agent,
        model,
    })
}

pub fn plan_targets(
    work: &ProjectWork,
    action: ProjectTaskAction,
    stopped: Option<&BTreeSet<StoppedTarget>>,
) -> Result<Vec<PlannedTarget>, String> {
    match action {
        ProjectTaskAction::Stop | ProjectTaskAction::Remove => {
            if work.has_cancelling() {
                return Err(
                    "A task is still stopping. Check the Project again before removing it."
                        .to_owned(),
                );
            }
            let mut targets = Vec::new();
            for family in &work.families {
                for task in &family.tasks {
                    if task.is_running() {
                        targets.push(PlannedTarget::Task {
                            root_id: family.root_id.clone(),
                            session_id: task.session_id.clone(),
                            run: task.run,
                            stamp: task.stamp(),
                            stopped_at: task.updated.or(task.started_at),
                        });
                    }
                }
                for shell in &family.shells {
                    if crate::team::is_shell_running(&shell.status) {
                        targets.push(PlannedTarget::Shell {
                            root_id: family.root_id.clone(),
                            shell_id: shell.id.clone(),
                            stamp: shell_stamp(&family.root_id, shell),
                        });
                    }
                }
            }
            Ok(targets)
        }
        ProjectTaskAction::Restart => {
            let Some(stopped) = stopped.filter(|set| !set.is_empty()) else {
                return Err(
                    "Only the tasks stopped together in this Project can restart. Refresh their status first."
                        .to_owned(),
                );
            };
            let mut targets = Vec::new();
            for family in &work.families {
                for task in &family.tasks {
                    let stamp = task.stamp();
                    if stopped.contains(&stamp) {
                        if task.state != "cancelled" {
                            return Err(
                                "Only the tasks stopped together in this Project can restart. Refresh their status first."
                                    .to_owned(),
                            );
                        }
                        targets.push(PlannedTarget::Task {
                            root_id: family.root_id.clone(),
                            session_id: task.session_id.clone(),
                            run: task.run,
                            stamp,
                            stopped_at: task.updated.or(task.started_at),
                        });
                    }
                }
                for shell in &family.shells {
                    let stamp = shell_stamp(&family.root_id, shell);
                    if stopped.contains(&stamp) {
                        if shell.status != "killed" {
                            return Err(
                                "Only the tasks stopped together in this Project can restart. Refresh their status first."
                                    .to_owned(),
                            );
                        }
                        targets.push(PlannedTarget::Shell {
                            root_id: family.root_id.clone(),
                            shell_id: shell.id.clone(),
                            stamp,
                        });
                    }
                }
            }
            if targets.len() != stopped.len() {
                return Err(
                    "Only the tasks stopped together in this Project can restart. Refresh their status first."
                        .to_owned(),
                );
            }
            Ok(targets)
        }
    }
}

pub fn select_after_remove(
    groups: &[ProjectGroup],
    removed: &[String],
    current: Option<&str>,
) -> Option<String> {
    if let Some(current) = current
        && !removed.iter().any(|id| id == current)
        && groups.iter().any(|group| group.id == current)
    {
        return Some(current.to_owned());
    }
    groups
        .iter()
        .find(|group| !removed.iter().any(|id| id == &group.id))
        .map(|group| group.id.clone())
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct StoppedKey {
    pub generation: u64,
    pub revision: u64,
    pub group_id: String,
    pub group_revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkRead {
    pub generation: u64,
    pub revision: u64,
    pub group_revision: u64,
    pub refreshing: bool,
    pub work: crate::project_home::Observation<ProjectWork>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectControls {
    pub work: BTreeMap<String, WorkRead>,
    pub stopped: BTreeMap<StoppedKey, BTreeSet<StoppedTarget>>,
    pub pending: BTreeSet<String>,
    pub errors: BTreeMap<String, String>,
    pub removed: Vec<String>,
}

impl ProjectControls {
    pub fn work_for(&self, state: &State, group: &ProjectGroup) -> Option<&WorkRead> {
        let revision = state.connection.revision()?;
        self.work.get(&group.id).filter(|entry| {
            entry.generation == state.connection.generation
                && entry.revision == revision
                && entry.group_revision == group.revision
        })
    }

    pub fn stopped_key(state: &State, group: &ProjectGroup) -> Option<StoppedKey> {
        Some(StoppedKey {
            generation: state.connection.generation,
            revision: state.connection.revision()?,
            group_id: group.id.clone(),
            group_revision: group.revision,
        })
    }

    pub fn can_restart(&self, state: &State, group: &ProjectGroup) -> bool {
        if self.pending.contains(&group.id) {
            return false;
        }
        let Some(key) = Self::stopped_key(state, group) else {
            return false;
        };
        self.stopped
            .get(&key)
            .is_some_and(|targets| !targets.is_empty())
    }

    pub fn is_removed(&self, group_id: &str) -> bool {
        self.removed.iter().any(|id| id == group_id)
    }

    pub fn remove_from_list(&mut self, group_id: String) {
        if !self.is_removed(&group_id) {
            self.removed.push(group_id);
        }
    }

    pub fn restore_to_list(&mut self, group_id: &str) -> bool {
        let before = self.removed.len();
        self.removed.retain(|id| id != group_id);
        self.removed.len() != before
    }
}
