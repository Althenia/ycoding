use crate::ui::Team;
use crate::workspace::WorkspaceError;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const SHELL_CONTROL_OPERATION_ID: u32 = 5061;
pub const SHELL_CONTROL_OPERATION_NAME: &str = "session.team.shell.control";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellAction {
    Stop,
    Remove,
    Restore,
    Restart,
}

impl ShellAction {
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Remove => "remove",
            Self::Restore => "restore",
            Self::Restart => "restart",
        }
    }
}

pub(crate) const SHELL_GONE: &str = "This shell is no longer reported for the current family.";
const SHELL_GONE_END: &str = "is gone. Nothing was stopped, restarted or removed.";

pub(crate) fn shell_gone_notice(command: &str) -> String {
    let command = command.trim();
    let mut name: String = command
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect();
    if name.len() < command.len() {
        name.push('…');
    }
    if name.is_empty() {
        format!("Not sent: that shell {SHELL_GONE_END}")
    } else {
        format!("Not sent: the shell “{name}” {SHELL_GONE_END}")
    }
}

pub(crate) fn is_shell_gone_notice(notice: &str) -> bool {
    notice.starts_with("Not sent: ") && notice.ends_with(SHELL_GONE_END)
}

pub fn validate_shell_id(shell_id: &str) -> Result<&str, WorkspaceError> {
    let len = shell_id.encode_utf16().count();
    if !(4..=128).contains(&len) {
        return Err(WorkspaceError::NotSent(
            "Shell identifier must be between 4 and 128 characters.",
        ));
    }
    Ok(shell_id)
}

pub fn shell_control_payload(shell_id: &str, action: ShellAction) -> Result<Value, WorkspaceError> {
    let id = validate_shell_id(shell_id)?;
    Ok(json!({
        "payload": {
            "shellID": id,
            "action": action.wire(),
        }
    }))
}

pub fn shell_action_allowed(
    status: &str,
    action: ShellAction,
    observed_pid: Option<u64>,
    expected_pid: Option<u64>,
) -> bool {
    if expected_pid != observed_pid {
        return false;
    }
    match action {
        ShellAction::Stop => {
            crate::team::is_shell_running(status) && observed_pid.is_some_and(|pid| pid > 0)
        }
        ShellAction::Restart | ShellAction::Remove | ShellAction::Restore => {
            matches!(
                status,
                "exited" | "timeout" | "memory-limit" | "killed" | "failed"
            )
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Target {
    Subagent(String, Option<u64>),
    Shell(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    Requested,
    Confirmed,
    NotConfirmed(String),
    Failed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Confirmed,
    NotConfirmed(String),
    Failed(String),
}

impl Outcome {
    pub fn from_result(result: Result<(), &WorkspaceError>) -> Self {
        match result {
            Ok(()) => Self::Confirmed,
            Err(error)
                if matches!(
                    error,
                    WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_)
                ) =>
            {
                Self::NotConfirmed(error.to_string())
            }
            Err(error) => Self::Failed(error.to_string()),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentArchives {
    sequence: u64,
    entries: BTreeMap<String, AgentArchive>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AgentArchive {
    pub revision: u64,
    pub master_id: String,
    pub child_id: String,
    pub created: Option<u64>,
    pub title: String,
    pub archived: bool,
    pub phase: Phase,
    pub ticket: u64,
}

impl AgentArchive {
    pub fn removed(&self) -> bool {
        match self.phase {
            Phase::Confirmed => self.archived,
            Phase::Requested | Phase::Failed(_) | Phase::NotConfirmed(_) => !self.archived,
        }
    }

    pub fn restore(&self) -> crate::ui::Intent {
        crate::ui::Intent::ArchiveTeamChild {
            revision: self.revision,
            master_id: self.master_id.clone(),
            child_id: self.child_id.clone(),
            created: self.created,
            archived: false,
        }
    }
}

impl AgentArchives {
    pub(crate) fn scoped(&self, revision: u64, team: &Team) -> impl Iterator<Item = &AgentArchive> {
        self.entries.values().filter(move |entry| {
            entry.revision == revision
                && entry.master_id == team.session_id
                && team
                    .children
                    .iter()
                    .find(|c| c.session_id == entry.child_id)
                    .is_none_or(|c| {
                        c.created == entry.created
                            && matches!(
                                c.status.as_str(),
                                "completed" | "cancelled" | "failed" | "lost"
                            )
                    })
        })
    }

    pub(crate) fn begin(
        state: &mut crate::ui::State,
        intent: crate::ui::Intent,
    ) -> Option<AgentArchive> {
        let crate::ui::Intent::ArchiveTeamChild {
            revision,
            master_id,
            child_id,
            created,
            archived,
        } = intent
        else {
            return None;
        };
        let (team, current) = crate::team::current(state)?;
        if revision != current
            || team.session_id != master_id
            || child_id == master_id
            || team.shells.iter().any(|shell| {
                shell.owner_session_id == child_id && crate::team::is_shell_running(&shell.status)
            })
        {
            return None;
        }
        let previous = state
            .team_archives
            .scoped(revision, team)
            .find(|entry| entry.child_id == child_id);
        if previous
            .is_some_and(|entry| matches!(entry.phase, Phase::Requested | Phase::NotConfirmed(_)))
            || previous.is_some_and(AgentArchive::removed) == archived
        {
            return None;
        }
        let title = if archived {
            let child = team.children.iter().find(|c| {
                c.session_id == child_id
                    && c.created == created
                    && matches!(
                        c.status.as_str(),
                        "completed" | "cancelled" | "failed" | "lost"
                    )
            })?;
            child.title.clone()
        } else {
            previous
                .filter(|entry| entry.created == created)?
                .title
                .clone()
        };
        let controls = &mut state.team_archives;
        controls.entries.retain(|_, e| e.revision == revision);
        controls.sequence = controls.sequence.wrapping_add(1);
        let entry = AgentArchive {
            revision,
            master_id,
            child_id,
            created,
            title,
            archived,
            phase: Phase::Requested,
            ticket: controls.sequence,
        };
        controls
            .entries
            .insert(entry.child_id.clone(), entry.clone());
        Some(entry)
    }

    pub(crate) fn settle(
        &mut self,
        request: &AgentArchive,
        result: Result<(), WorkspaceError>,
    ) -> bool {
        let Some(entry) = self
            .entries
            .get_mut(&request.child_id)
            .filter(|e| **e == *request && e.phase == Phase::Requested)
        else {
            return false;
        };
        entry.phase = match Outcome::from_result(result.as_ref().map(|_| ())) {
            Outcome::Confirmed => Phase::Confirmed,
            Outcome::Failed(message) => Phase::Failed(message),
            Outcome::NotConfirmed(message) => Phase::NotConfirmed(message),
        };
        true
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShellControls {
    sequence: u64,
    results: BTreeMap<String, ShellResult>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ShellRequest {
    pub command: String,
    pub revision: u64,
    pub master_id: String,
    pub shell_id: String,
    pub owner_id: String,
    pub action: ShellAction,
    pub expected_pid: Option<u64>,
    pub ticket: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ShellResult {
    pub request: ShellRequest,
    pub phase: Phase,
    pub replacement: Option<String>,
    pub removed: bool,
}

impl ShellResult {
    pub fn permits(&self, action: ShellAction) -> bool {
        if matches!(self.phase, Phase::Requested | Phase::NotConfirmed(_)) {
            return false;
        }
        if action == ShellAction::Restore {
            return self.removed;
        }
        let already_sent = self.phase == Phase::Confirmed
            && self.request.action == action
            && matches!(action, ShellAction::Stop | ShellAction::Restart);
        !self.removed && !already_sent
    }
}

impl ShellControls {
    pub(crate) fn scoped(&self, revision: u64, master: &str) -> impl Iterator<Item = &ShellResult> {
        self.results.values().filter(move |entry| {
            entry.request.revision == revision && entry.request.master_id == master
        })
    }

    pub(crate) fn result(&self, revision: u64, master: &str, shell: &str) -> Option<&ShellResult> {
        self.results
            .get(shell)
            .filter(|entry| entry.request.revision == revision && entry.request.master_id == master)
    }

    pub(crate) fn begin(
        state: &mut crate::ui::State,
        intent: crate::ui::Intent,
    ) -> Option<ShellRequest> {
        let crate::ui::Intent::TeamShellControl {
            revision,
            master_id,
            shell_id,
            action,
            expected_pid,
        } = intent
        else {
            return None;
        };
        let (team, current) = crate::team::current(state)?;
        if revision != current || master_id != team.session_id {
            return None;
        }
        let previous = state
            .team_shell_controls
            .result(revision, &master_id, &shell_id);
        if previous.is_some_and(|result| !result.permits(action)) {
            return None;
        }
        let shell = team.shells.iter().find(|shell| shell.id == shell_id);
        let removed = previous.is_some_and(|result| result.removed);
        let owner_id = if action == ShellAction::Restore {
            let receipt = previous?;
            if !removed
                || expected_pid.is_some()
                || shell.is_some_and(|shell| {
                    shell.owner_session_id != receipt.request.owner_id
                        || crate::team::is_shell_running(&shell.status)
                })
            {
                return None;
            }
            receipt.request.owner_id.clone()
        } else {
            let shell = shell?;
            if !shell_action_allowed(&shell.status, action, shell.pid, expected_pid)
                || shell.owner_session_id.is_empty()
            {
                return None;
            }
            shell.owner_session_id.clone()
        };
        let command = match &state.team_shell_records {
            crate::ui::Read::Ready(records) => records
                .value
                .iter()
                .find(|record| record.id == shell_id)
                .map(|record| record.command.clone()),
            _ => None,
        }
        .or_else(|| {
            state
                .team_shell_controls
                .result(revision, &master_id, &shell_id)
                .map(|result| result.request.command.clone())
        })
        .unwrap_or_default();
        let controls = &mut state.team_shell_controls;
        controls.results.retain(|_, entry| {
            entry.request.master_id == master_id && entry.request.revision == revision
        });
        controls.sequence = controls.sequence.wrapping_add(1);
        let request = ShellRequest {
            command,
            revision,
            master_id,
            shell_id,
            owner_id,
            action,
            expected_pid,
            ticket: controls.sequence,
        };
        controls.results.insert(
            request.shell_id.clone(),
            ShellResult {
                request: request.clone(),
                phase: Phase::Requested,
                replacement: None,
                removed,
            },
        );
        Some(request)
    }

    pub(crate) fn settle(
        &mut self,
        request: &ShellRequest,
        outcome: Result<Option<String>, WorkspaceError>,
    ) -> bool {
        let Some(entry) = self
            .results
            .get_mut(&request.shell_id)
            .filter(|entry| entry.request == *request && entry.phase == Phase::Requested)
        else {
            return false;
        };
        match outcome {
            Ok(replacement) => {
                entry.phase = Phase::Confirmed;
                entry.removed = request.action == ShellAction::Remove;
                if request.action == ShellAction::Restart {
                    entry.replacement = replacement;
                }
            }
            Err(error @ (WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_))) => {
                entry.phase = Phase::NotConfirmed(error.to_string())
            }
            Err(error) => entry.phase = Phase::Failed(error.to_string()),
        }
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    CancelSubagent {
        revision: u64,
        run: u64,
        master_id: String,
        child_id: String,
        ticket: u64,
    },
    KillShell {
        revision: u64,
        master_id: String,
        shell_id: String,
        directory: String,
        ticket: u64,
    },
}

impl Command {
    pub fn target(&self) -> Target {
        match self {
            Self::CancelSubagent { child_id, run, .. } => {
                Target::Subagent(child_id.clone(), Some(*run))
            }
            Self::KillShell { shell_id, .. } => Target::Shell(shell_id.clone()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    shell: Option<crate::ui::TeamShell>,
    ticket: u64,
    phase: Phase,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamControls {
    scope: Option<(u64, String)>,
    next: u64,
    entries: BTreeMap<Target, Entry>,
}

fn process<'a>(team: &'a Team, target: &Target) -> Option<&'a crate::ui::TeamShell> {
    let Target::Shell(id) = target else {
        return None;
    };
    team.shells.iter().find(|row| &row.id == id)
}

fn live(team: &Team, target: &Target) -> bool {
    match target {
        Target::Subagent(id, run) => team.children.iter().any(|child| {
            &child.session_id == id
                && run.is_some()
                && *run == child.run
                && matches!(child.status.as_str(), "running" | "waiting")
        }),
        Target::Shell(id) => team
            .shells
            .iter()
            .any(|shell| &shell.id == id && shell.status == "running"),
    }
}

impl TeamControls {
    fn enter(&mut self, revision: u64, master: &str) {
        if self
            .scope
            .as_ref()
            .is_none_or(|(known, id)| *known != revision || id != master)
        {
            self.entries.clear();
            self.scope = Some((revision, master.to_owned()));
        }
    }

    pub fn observe(&mut self, team: &Team, revision: u64) {
        self.enter(revision, &team.session_id);
        self.entries.retain(|target, entry| {
            live(team, target) && process(team, target) == entry.shell.as_ref()
        });
    }

    pub fn can_request(&self, team: &Team, revision: u64, target: &Target) -> bool {
        let same_scope = self
            .scope
            .as_ref()
            .is_some_and(|(known, id)| *known == revision && *id == team.session_id);
        let blocked = same_scope
            && self
                .entries
                .get(target)
                .is_some_and(|entry| !matches!(entry.phase, Phase::Failed(_)));
        live(team, target) && !blocked
    }

    pub fn request(&mut self, team: &Team, revision: u64, target: Target) -> Option<Command> {
        self.enter(revision, &team.session_id);
        if !self.can_request(team, revision, &target) {
            return None;
        }
        self.next += 1;
        let ticket = self.next;
        let command = match &target {
            Target::Subagent(child, run) => Command::CancelSubagent {
                run: (*run)?,
                revision,
                master_id: team.session_id.clone(),
                child_id: child.clone(),
                ticket,
            },
            Target::Shell(shell) => Command::KillShell {
                revision,
                master_id: team.session_id.clone(),
                shell_id: shell.clone(),
                directory: team
                    .shells
                    .iter()
                    .find(|row| &row.id == shell)?
                    .directory
                    .clone(),
                ticket,
            },
        };
        let shell = process(team, &target).cloned();
        self.entries.insert(
            target,
            Entry {
                shell,
                ticket,
                phase: Phase::Requested,
            },
        );
        Some(command)
    }

    pub fn settle(&mut self, command: &Command, outcome: Outcome) -> bool {
        let (revision, master, ticket) = match command {
            Command::CancelSubagent {
                revision,
                master_id,
                ticket,
                ..
            }
            | Command::KillShell {
                revision,
                master_id,
                ticket,
                ..
            } => (*revision, master_id, *ticket),
        };
        if self.scope.as_ref() != Some(&(revision, master.clone())) {
            return false;
        }
        let Some(entry) = self.entries.get_mut(&command.target()) else {
            return false;
        };
        if entry.ticket != ticket || entry.phase != Phase::Requested {
            return false;
        }
        entry.phase = match outcome {
            Outcome::Confirmed => Phase::Confirmed,
            Outcome::NotConfirmed(reason) => Phase::NotConfirmed(reason),
            Outcome::Failed(reason) => Phase::Failed(reason),
        };
        true
    }

    pub fn phase(&self, target: &Target) -> Option<&Phase> {
        self.entries.get(target).map(|entry| &entry.phase)
    }

    pub fn label(&self, team: &Team, revision: u64, target: &Target) -> Option<String> {
        if self.scope != Some((revision, team.session_id.clone())) {
            return None;
        }
        let verb = match target {
            Target::Subagent(..) => "Cancel",
            Target::Shell(_) => "Kill",
        };
        Some(match self.phase(target)? {
            Phase::Requested => format!("{verb} requested. Waiting for the backend."),
            Phase::Confirmed => {
                format!("{verb} accepted by the backend. Waiting for the reported state to change.")
            }
            Phase::NotConfirmed(reason) => format!("{reason} It was not resent."),
            Phase::Failed(reason) => reason.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{TeamChild, TeamShell};

    fn team(master: &str, child_status: &str, shell_status: &str) -> Team {
        Team {
            session_id: master.into(),
            children: vec![TeamChild {
                run: Some(1),
                session_id: "ses_child".into(),
                status: child_status.into(),
                ..TeamChild::default()
            }],
            shells: vec![TeamShell {
                id: "sh_one".into(),
                owner_session_id: master.into(),
                status: shell_status.into(),
                directory: "/work/project".into(),
                pid: None,
            }],
            ..Team::default()
        }
    }

    fn child() -> Target {
        Target::Subagent("ses_child".into(), Some(1))
    }

    #[test]
    fn a_request_names_the_exact_master_revision_and_target_and_is_not_confirmed_yet() {
        let mut controls = TeamControls::default();
        let team = team("ses_master", "running", "running");
        let command = controls.request(&team, 3, child()).unwrap();
        assert_eq!(
            command,
            Command::CancelSubagent {
                revision: 3,
                run: 1,
                master_id: "ses_master".into(),
                child_id: "ses_child".into(),
                ticket: 1
            }
        );
        assert_eq!(controls.phase(&child()), Some(&Phase::Requested));
        assert!(controls.request(&team, 3, child()).is_none());
        let shell = controls
            .request(&team, 3, Target::Shell("sh_one".into()))
            .unwrap();
        assert!(
            matches!(&shell, Command::KillShell { directory, .. } if directory == "/work/project")
        );
    }

    #[test]
    fn only_a_reported_live_target_can_be_controlled() {
        let mut controls = TeamControls::default();
        assert!(
            controls
                .request(&team("ses_master", "completed", "exited"), 1, child())
                .is_none()
        );
        assert!(
            controls
                .request(
                    &team("ses_master", "running", "exited"),
                    1,
                    Target::Shell("sh_one".into())
                )
                .is_none()
        );
        assert!(
            controls
                .request(
                    &team("ses_master", "running", "running"),
                    1,
                    Target::Subagent("ses_other".into(), Some(1))
                )
                .is_none()
        );
    }

    #[test]
    fn confirmed_failed_and_unconfirmed_are_distinct_and_only_failure_allows_another_request() {
        let team = team("ses_master", "running", "running");
        for (outcome, again) in [
            (Outcome::Confirmed, false),
            (
                Outcome::NotConfirmed("Not confirmed: the reply was lost.".into()),
                false,
            ),
            (Outcome::Failed("Not sent: no connection.".into()), true),
        ] {
            let mut controls = TeamControls::default();
            let command = controls.request(&team, 1, child()).unwrap();
            assert!(controls.settle(&command, outcome));
            assert_eq!(controls.request(&team, 1, child()).is_some(), again);
        }
    }

    #[test]
    fn a_late_reply_for_a_replaced_request_revision_or_master_changes_nothing() {
        let running = team("ses_master", "running", "running");
        let mut controls = TeamControls::default();
        let first = controls.request(&running, 1, child()).unwrap();
        assert!(controls.settle(&first, Outcome::Failed("Not sent: no connection.".into())));
        let second = controls.request(&running, 1, child()).unwrap();
        assert!(!controls.settle(&first, Outcome::Confirmed));
        assert_eq!(controls.phase(&child()), Some(&Phase::Requested));
        controls.observe(&running, 2);
        assert!(!controls.settle(&second, Outcome::Confirmed));
        assert_eq!(controls.phase(&child()), None);
        let third = controls.request(&running, 2, child()).unwrap();
        controls.observe(&team("ses_other", "running", "running"), 2);
        assert!(!controls.settle(&third, Outcome::Confirmed));
    }

    #[test]
    fn an_observed_terminal_state_retires_the_request_and_ignores_its_late_reply() {
        let mut controls = TeamControls::default();
        let command = controls
            .request(&team("ses_master", "running", "running"), 1, child())
            .unwrap();
        controls.observe(&team("ses_master", "cancelled", "running"), 1);
        assert_eq!(controls.phase(&child()), None);
        assert!(!controls.settle(&command, Outcome::Confirmed));
    }

    #[test]
    fn labels_say_which_stage_the_backend_reached() {
        let mut controls = TeamControls::default();
        let team = team("ses_master", "running", "running");
        let command = controls.request(&team, 1, child()).unwrap();
        assert_eq!(
            controls.label(&team, 1, &child()).unwrap(),
            "Cancel requested. Waiting for the backend."
        );
        controls.settle(&command, Outcome::Confirmed);
        assert!(
            controls
                .label(&team, 1, &child())
                .unwrap()
                .starts_with("Cancel accepted by the backend.")
        );
        assert_eq!(Outcome::from_result(Ok(())), Outcome::Confirmed);
        assert!(matches!(
            Outcome::from_result(Err(&WorkspaceError::NotConfirmed("x."))),
            Outcome::NotConfirmed(_)
        ));
        assert!(matches!(
            Outcome::from_result(Err(&WorkspaceError::NotSent("x."))),
            Outcome::Failed(_)
        ));
    }

    #[test]
    fn shell_control_uses_exact_5061_contract_and_guards_pid_and_state() {
        assert_eq!(SHELL_CONTROL_OPERATION_ID, 5061);
        assert_eq!(SHELL_CONTROL_OPERATION_NAME, "session.team.shell.control");
        assert_eq!(
            shell_control_payload("sh_1234", ShellAction::Stop).unwrap(),
            json!({"payload": {"shellID": "sh_1234", "action": "stop"}})
        );
        assert_eq!(
            shell_control_payload("sh_1234", ShellAction::Remove).unwrap(),
            json!({"payload": {"shellID": "sh_1234", "action": "remove"}})
        );
        assert_eq!(
            shell_control_payload("sh_1234", ShellAction::Restore).unwrap(),
            json!({"payload": {"shellID": "sh_1234", "action": "restore"}})
        );
        assert_eq!(
            shell_control_payload("sh_1234", ShellAction::Restart).unwrap(),
            json!({"payload": {"shellID": "sh_1234", "action": "restart"}})
        );
        assert!(shell_control_payload("ab", ShellAction::Stop).is_err());
        assert!(shell_action_allowed(
            "running",
            ShellAction::Stop,
            Some(42),
            Some(42)
        ));
        assert!(!shell_action_allowed(
            "running",
            ShellAction::Stop,
            Some(99),
            Some(42)
        ));
        assert!(!shell_action_allowed(
            "exited",
            ShellAction::Stop,
            Some(42),
            Some(42)
        ));
        assert!(shell_action_allowed(
            "exited",
            ShellAction::Restart,
            Some(42),
            Some(42)
        ));
        assert!(!shell_action_allowed(
            "running",
            ShellAction::Remove,
            Some(42),
            None
        ));
        assert!(shell_action_allowed(
            "exited",
            ShellAction::Restore,
            None,
            None
        ));
    }

    #[test]
    fn team_shell_actions_reject_unknown_state_missing_identity_and_late_receipts() {
        assert!(!shell_action_allowed(
            "running",
            ShellAction::Stop,
            Some(22),
            None
        ));
        assert!(!shell_action_allowed(
            "running",
            ShellAction::Stop,
            None,
            None
        ));
        assert!(!shell_action_allowed(
            "running",
            ShellAction::Restore,
            Some(22),
            Some(22)
        ));
        assert!(!shell_action_allowed(
            "unknown",
            ShellAction::Restart,
            Some(22),
            Some(22)
        ));
        let mut data = team("ses_master", "running", "running");
        data.shells[0].pid = Some(22);
        let target = Target::Shell("sh_one".into());
        let mut controls = TeamControls::default();
        let old = controls.request(&data, 1, target.clone()).unwrap();
        data.shells[0].owner_session_id = "ses_child".into();
        controls.observe(&data, 1);
        assert!(!controls.settle(&old, Outcome::Confirmed));
        assert!(controls.can_request(&data, 1, &target));
    }
}
