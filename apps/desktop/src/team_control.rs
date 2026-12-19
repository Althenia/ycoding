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
    if expected_pid.is_some() && expected_pid != observed_pid {
        return false;
    }
    let running = matches!(status, "running" | "starting");
    match action {
        ShellAction::Stop => running,
        ShellAction::Restart => !running,
        ShellAction::Remove => !running,
        ShellAction::Restore => true,
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Target {
    Subagent(String),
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
            Err(error) if matches!(error, WorkspaceError::NotConfirmed(_)) => {
                Self::NotConfirmed(error.to_string())
            }
            Err(error) => Self::Failed(error.to_string()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    CancelSubagent {
        revision: u64,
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
            Self::CancelSubagent { child_id, .. } => Target::Subagent(child_id.clone()),
            Self::KillShell { shell_id, .. } => Target::Shell(shell_id.clone()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    ticket: u64,
    phase: Phase,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamControls {
    scope: Option<(u64, String)>,
    next: u64,
    entries: BTreeMap<Target, Entry>,
}

fn live(team: &Team, target: &Target) -> bool {
    match target {
        Target::Subagent(id) => team.children.iter().any(|child| {
            &child.session_id == id && matches!(child.status.as_str(), "running" | "waiting")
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
        self.entries.retain(|target, _| live(team, target));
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
            Target::Subagent(child) => Command::CancelSubagent {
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
        self.entries.insert(
            target,
            Entry {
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
            Target::Subagent(_) => "Cancel",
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
        Target::Subagent("ses_child".into())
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
                    Target::Subagent("ses_other".into())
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
}
