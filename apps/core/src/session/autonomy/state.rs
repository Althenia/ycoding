use super::goal_state::{
    GoalFailure, GoalPhase, GoalRecovery, GoalRework, GoalSupervision, GoalWait,
};
use crate::session::prompt_cache::{canonical_json, sha256};
use ycoding_schema::{DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString};

pub const DEFAULT_MAX_NO_PROGRESS: u64 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalStatus {
    Active,
    Completed,
    Stopped,
    Exhausted,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Exhausted => "exhausted",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "completed" => Some(Self::Completed),
            "stopped" => Some(Self::Stopped),
            "exhausted" => Some(Self::Exhausted),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    pub text: LosslessString,
    pub raw_text: Option<LosslessString>,
    pub status: GoalStatus,
    pub iteration: u64,
    pub no_progress: u64,
    pub max_no_progress: u64,
    pub last_progress_digest: Option<LosslessString>,
    pub phase: Option<GoalPhase>,
    pub wait: Option<GoalWait>,
    pub rework: Option<u64>,
    pub rework_open: Option<Vec<GoalRework>>,
    pub stalls: Option<u64>,
    pub failure: Option<GoalFailure>,
    pub recovery: Option<GoalRecovery>,
    pub supervision: Option<GoalSupervision>,
    pub accepted: Option<u64>,
    pub set_by_session: bool,
    pub user_text: Option<LosslessString>,
}

impl Goal {
    pub fn new(text: &str, raw_text: Option<&str>, max_no_progress: Option<u64>) -> Self {
        Self {
            text: text.trim().into(),
            raw_text: Some(raw_text.unwrap_or(text).trim().into()),
            status: GoalStatus::Active,
            iteration: 0,
            no_progress: 0,
            max_no_progress: max_no_progress.unwrap_or(DEFAULT_MAX_NO_PROGRESS).max(1),
            last_progress_digest: None,
            phase: None,
            wait: None,
            rework: None,
            rework_open: None,
            stalls: None,
            failure: None,
            recovery: None,
            supervision: None,
            accepted: None,
            set_by_session: false,
            user_text: None,
        }
    }

    pub fn session_written(&self) -> bool {
        self.set_by_session || self.user_text.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.status == GoalStatus::Active
    }

    pub fn phase(&self) -> GoalPhase {
        if let Some(failure) = &self.failure {
            return if failure.recovering {
                GoalPhase::Rework
            } else {
                GoalPhase::Stalled
            };
        }
        if self.wait.is_some() {
            return GoalPhase::Waiting;
        }
        if self
            .supervision
            .as_ref()
            .is_some_and(|supervision| supervision.suppressed_condition.is_some())
        {
            return GoalPhase::Stalled;
        }
        if self
            .rework_open
            .as_ref()
            .is_some_and(|open| !open.is_empty())
        {
            return GoalPhase::Rework;
        }
        GoalPhase::Active
    }

    pub(super) fn normalize_phase(&mut self) {
        self.phase = match self.phase() {
            GoalPhase::Active => None,
            phase => Some(phase),
        };
    }

    pub fn describe(&self) -> String {
        let wait = self
            .wait
            .map(|wait| format!(" (waiting on {})", wait.as_str()))
            .unwrap_or_default();
        let mut lines = vec![format!(
            "Goal phase: {}{wait}; rework {}; stalled units stopped {}; no progress {}/{}",
            self.phase().as_str(),
            self.rework.unwrap_or(0),
            self.stalls.unwrap_or(0),
            self.no_progress,
            self.max_no_progress
        )];
        for item in self.rework_open.iter().flatten() {
            lines.push(format!(
                "Open rework (unfinished): {} — {}",
                item.unit.to_utf8().unwrap_or_default(),
                item.reason.to_utf8().unwrap_or_default()
            ));
        }
        if let Some(failure) = &self.failure {
            lines.push(format!(
                "Unresolved failure {} ({} on {}, {} occurrence{}){}",
                failure.fingerprint.to_utf8().unwrap_or_default(),
                failure.class.to_utf8().unwrap_or_default(),
                failure.unit.to_utf8().unwrap_or_default(),
                failure.count,
                if failure.count == 1 { "" } else { "s" },
                if failure.recovering {
                    ""
                } else {
                    "; waiting for a changed condition"
                }
            ));
        }
        if let Some(supervision) = &self.supervision {
            if let Some(kind) = supervision.last_kind {
                let focus = supervision
                    .last_focus
                    .as_ref()
                    .and_then(|value| value.to_utf8().ok())
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| format!(" [focus: {value}]"))
                    .unwrap_or_default();
                let repeat = if supervision.repeat_count > 0 {
                    format!(
                        " (repeat #{} on unchanged evidence)",
                        supervision.repeat_count
                    )
                } else {
                    String::new()
                };
                let directive = supervision
                    .last_directive
                    .as_ref()
                    .and_then(|value| value.to_utf8().ok())
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| format!(" — {value}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "Previous Goal intervention: {}{focus}{repeat}{directive}",
                    kind.label()
                ));
            }
            if supervision.suppressed_condition.is_some() {
                let reason = supervision
                    .suppressed_reason
                    .as_ref()
                    .and_then(|value| value.to_utf8().ok())
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| {
                        "waiting for new user input, tool outcome, or state change".into()
                    });
                lines.push(format!("Supervision hold (stalled): {reason}"));
            }
        }
        lines.join("\n")
    }

    fn with_status(&self, status: GoalStatus) -> Self {
        Self {
            status,
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GoalChange {
    Stop,
    Resume,
    Replace {
        text: String,
        raw_text: Option<String>,
        max_no_progress: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecisionMode {
    #[default]
    Manual,
    ApproveForMe,
    Auto,
}

impl DecisionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::ApproveForMe => "approve_for_me",
            Self::Auto => "auto",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "manual" => Some(Self::Manual),
            "approve_for_me" => Some(Self::ApproveForMe),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    fn decode(value: &str) -> Option<Self> {
        match value {
            "yolo" => Some(Self::Auto),
            value => Self::parse(value),
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Manual => 0,
            Self::ApproveForMe => 1,
            Self::Auto => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExecutionMode {
    #[default]
    Sandboxed,
    FullAccess,
}

impl ExecutionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sandboxed => "sandboxed",
            Self::FullAccess => "full_access",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sandboxed" => Some(Self::Sandboxed),
            "full_access" => Some(Self::FullAccess),
            _ => None,
        }
    }

    pub fn accepts_grant(self, granted_in: Self) -> bool {
        match granted_in {
            Self::FullAccess => true,
            Self::Sandboxed => self == Self::Sandboxed,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sandboxed => "Sandboxed",
            Self::FullAccess => "Full Access",
        }
    }

    pub fn notice(self) -> &'static str {
        match self {
            Self::Sandboxed => {
                "Execution mode: Sandboxed. Shell commands run confined to the workspace, Git common directory, temporary directories, YCoding directories, and configured writable paths, with network denied except loopback unless allowed by config. When the sandbox blocks a command, rerun it with the shell escalate option to ask for permission instead of stopping."
            }
            Self::FullAccess => {
                "Execution mode: Full Access. Shell commands run unconfined with host-user filesystem, process, and network authority."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecisionChange {
    permissions: Option<DecisionMode>,
    guardrails: Option<DecisionMode>,
    answers: Option<DecisionMode>,
}

impl DecisionChange {
    pub fn new(
        permissions: Option<DecisionMode>,
        guardrails: Option<DecisionMode>,
        answers: Option<DecisionMode>,
    ) -> Option<Self> {
        (permissions.is_some() || guardrails.is_some() || answers.is_some()).then_some(Self {
            permissions,
            guardrails,
            answers,
        })
    }
}

/// A request is distinct from the retained goal. Only a successfully generated
/// goal may supply goal authority or wake its owner.
#[derive(Clone, Debug, PartialEq)]
pub struct GoalRequest {
    pub generation: u64,
    pub text: LosslessString,
    pub max_no_progress: u64,
    pub status: RequestStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestStatus {
    Accepted,
    Generating,
    Active,
    Failed(RequestFailure),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestFailure {
    ModelUnavailable,
    CalculationFailed,
    Interrupted,
    Superseded,
}

impl RequestStatus {
    pub fn in_flight(self) -> bool {
        matches!(self, Self::Accepted | Self::Generating)
    }
}

impl GoalRequest {
    fn encode(&self) -> JsonValue {
        use ycoding_schema::ObjectEncoder;
        let mut out = ObjectEncoder::new()
            .field("generation", &(self.generation as f64))
            .field("text", &self.text)
            .field("maxNoProgress", &(self.max_no_progress as f64));
        let phase = match self.status {
            RequestStatus::Accepted => "accepted",
            RequestStatus::Generating => "generating",
            RequestStatus::Active => "active",
            RequestStatus::Failed(code) => {
                let code = match code {
                    RequestFailure::ModelUnavailable => "model_unavailable",
                    RequestFailure::CalculationFailed => "calculation_failed",
                    RequestFailure::Interrupted => "interrupted",
                    RequestFailure::Superseded => "superseded",
                };
                out = out.field("failure", code);
                "failed"
            }
        };
        out.field("status", phase).finish()
    }

    fn read(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(fields) = value else {
            return None;
        };
        let string = |key: &str| match fields.get(&key.into())? {
            JsonValue::String(text) => Some(text),
            _ => None,
        };
        let status = match string("status")?.as_str()? {
            "accepted" => RequestStatus::Accepted,
            "generating" => RequestStatus::Generating,
            "active" => RequestStatus::Active,
            "failed" => RequestStatus::Failed(match string("failure")?.as_str()? {
                "model_unavailable" => RequestFailure::ModelUnavailable,
                "calculation_failed" => RequestFailure::CalculationFailed,
                "interrupted" => RequestFailure::Interrupted,
                "superseded" => RequestFailure::Superseded,
                _ => return None,
            }),
            _ => return None,
        };
        Some(Self {
            generation: integer(fields.get(&"generation".into())?).filter(|n| *n > 0)?,
            text: string("text")?.clone(),
            max_no_progress: integer(fields.get(&"maxNoProgress".into())?).filter(|n| *n > 0)?,
            status,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub goal_request: Option<GoalRequest>,
    pub permissions: DecisionMode,
    pub guardrails: DecisionMode,
    pub answers: DecisionMode,
    pub goal: Option<Goal>,
    pub defer: bool,
    pub execution: Option<ExecutionMode>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Effective {
    pub permissions: DecisionMode,
    pub guardrails: DecisionMode,
    pub answers: DecisionMode,
    pub goal_active: bool,
    pub deferred: bool,
    pub execution: ExecutionMode,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inherited {
    pub permissions: Option<LosslessString>,
    pub guardrails: Option<LosslessString>,
    pub answers: Option<LosslessString>,
}

impl Effective {
    pub fn can_auto_permission(self) -> bool {
        self.permissions == DecisionMode::Auto
    }

    pub fn can_auto_guardrail(self) -> bool {
        self.guardrails == DecisionMode::Auto
    }

    pub fn can_auto_answer(self) -> bool {
        self.answers == DecisionMode::Auto
    }

    pub fn can_review_permission(self) -> bool {
        self.permissions == DecisionMode::ApproveForMe
    }

    pub fn can_review_guardrail(self) -> bool {
        self.guardrails == DecisionMode::ApproveForMe
    }

    pub fn can_review_answer(self) -> bool {
        self.answers == DecisionMode::ApproveForMe
    }
}

pub(crate) fn resolve(
    chain: &[&State],
    root: &State,
) -> (DecisionMode, DecisionMode, DecisionMode) {
    let strongest = |pick: fn(&State) -> DecisionMode| {
        chain
            .iter()
            .map(|state| pick(state))
            .fold(DecisionMode::Manual, |best, mode| {
                if mode.rank() > best.rank() {
                    mode
                } else {
                    best
                }
            })
    };
    (
        strongest(|state| state.permissions),
        root.guardrails,
        strongest(|state| state.answers),
    )
}

impl State {
    pub fn effective(&self) -> Effective {
        Effective {
            permissions: self.permissions,
            guardrails: self.guardrails,
            answers: self.answers,
            goal_active: self.goal.as_ref().is_some_and(Goal::is_active),
            deferred: self.defer,
            execution: self.execution_mode(),
        }
    }

    pub fn read(value: Option<&JsonValue>) -> Self {
        value.and_then(decode).unwrap_or_default()
    }

    pub fn encode(&self) -> JsonValue {
        let mut object = JsonObject::new();
        object.insert("mode".into(), JsonValue::String("normal".into()));
        object.insert(
            "permissions".into(),
            JsonValue::String(self.permissions.as_str().into()),
        );
        object.insert(
            "guardrails".into(),
            JsonValue::String(self.guardrails.as_str().into()),
        );
        object.insert(
            "answers".into(),
            JsonValue::String(self.answers.as_str().into()),
        );
        if let Some(request) = &self.goal_request {
            object.insert("goalRequest".into(), request.encode());
        }
        if let Some(goal) = &self.goal {
            object.insert("goal".into(), encode_goal(goal));
        }
        if self.defer {
            object.insert("defer".into(), JsonValue::Object(JsonObject::new()));
        }
        if let Some(execution) = self.execution {
            object.insert(
                "execution".into(),
                JsonValue::String(execution.as_str().into()),
            );
        }
        JsonValue::Object(object)
    }

    pub fn execution_mode(&self) -> ExecutionMode {
        self.execution.unwrap_or(ExecutionMode::Sandboxed)
    }

    pub fn set_execution(&self, mode: ExecutionMode) -> Option<Self> {
        let target = Some(mode);
        (self.execution_mode() != mode || self.execution != target).then(|| Self {
            execution: target,
            ..self.clone()
        })
    }

    pub fn digest(&self) -> String {
        sha256(&canonical_json(&self.encode()))
    }

    pub fn is_deferred(&self) -> bool {
        self.defer
    }

    pub fn set_defer(&self, deferred: bool) -> Option<Self> {
        (self.defer != deferred).then(|| Self {
            defer: deferred,
            ..self.clone()
        })
    }

    pub fn set_decisions(&self, change: DecisionChange) -> Option<Self> {
        let next = Self {
            permissions: change.permissions.unwrap_or(self.permissions),
            guardrails: change.guardrails.unwrap_or(self.guardrails),
            answers: change.answers.unwrap_or(self.answers),
            ..self.clone()
        };
        (next != *self).then_some(next)
    }

    pub fn replace_goal(&self, goal: Goal) -> Self {
        Self {
            goal: Some(goal),
            ..self.clone()
        }
    }

    pub(crate) fn request_in_flight(&self) -> bool {
        self.goal_request
            .as_ref()
            .is_some_and(|request| request.status.in_flight())
    }

    pub(super) fn supersede_request(mut self) -> Self {
        if let Some(request) = self.goal_request.as_mut()
            && request.status.in_flight()
        {
            request.status = RequestStatus::Failed(RequestFailure::Superseded);
        }
        self
    }

    pub fn resume_goal(&self) -> Option<Self> {
        let goal = self.goal.as_ref()?;
        Some(
            Self {
                goal: Some(Goal {
                    failure: None,
                    wait: None,
                    recovery: None,
                    supervision: None,
                    phase: None,
                    set_by_session: false,
                    user_text: None,
                    ..goal.with_status(GoalStatus::Active)
                }),
                ..self.clone()
            }
            .supersede_request(),
        )
    }

    pub fn stop_goal(&self) -> Self {
        match &self.goal {
            Some(goal) if goal.status != GoalStatus::Stopped => Self {
                goal: Some(goal.with_status(GoalStatus::Stopped)),
                ..self.clone()
            },
            _ => self.clone(),
        }
        .supersede_request()
    }

    pub fn report(&self) -> Option<Self> {
        let goal = self.active_goal()?;
        let no_progress = goal.no_progress + 1;
        let status = if no_progress >= goal.max_no_progress {
            GoalStatus::Exhausted
        } else {
            GoalStatus::Active
        };
        Some(self.with_goal(Goal {
            status,
            no_progress,
            ..goal.clone()
        }))
    }

    pub fn complete(&self) -> Option<Self> {
        let goal = self.active_goal()?;
        Some(self.with_goal(goal.with_status(GoalStatus::Completed)))
    }

    pub fn advance(&self) -> Option<Self> {
        let goal = self.active_goal()?;
        let mut next = Goal {
            iteration: goal.iteration + 1,
            failure: None,
            wait: None,
            supervision: goal
                .supervision
                .as_ref()
                .map(GoalSupervision::cleared_suppression),
            ..goal.clone()
        };
        next.normalize_phase();
        Some(self.with_goal(next))
    }

    pub fn advance_with_supervision(&self, supervision: GoalSupervision) -> Option<Self> {
        let goal = self.active_goal()?;
        let mut next = Goal {
            iteration: goal.iteration + 1,
            failure: None,
            wait: None,
            supervision: Some(supervision),
            ..goal.clone()
        };
        next.normalize_phase();
        Some(self.with_goal(next))
    }

    pub fn change(&self, goal: Option<&GoalChange>) -> Option<Self> {
        let mut next = self.clone();
        let mut changed = false;
        match goal {
            None => {}
            Some(GoalChange::Stop) => {
                changed = true;
                next = next.stop_goal();
            }
            Some(GoalChange::Resume) => {
                if next.goal.as_ref().is_some_and(|goal| !goal.is_active()) {
                    next = next.resume_goal()?;
                    changed = true;
                }
            }
            Some(GoalChange::Replace {
                text,
                raw_text,
                max_no_progress,
            }) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Some(next);
                }
                let same_active = next.goal.as_ref().is_some_and(|goal| {
                    goal.is_active()
                        && !goal.session_written()
                        && goal
                            .raw_text
                            .as_ref()
                            .unwrap_or(&goal.text)
                            .as_str()
                            .is_some_and(|current| current == trimmed)
                });
                if same_active {
                    return None;
                }
                next = next.supersede_request();
                next.goal = Some(Goal::new(trimmed, raw_text.as_deref(), *max_no_progress));
                changed = true;
            }
        }
        changed.then_some(next)
    }

    pub fn approve_for_me_notice(&self) -> Option<&'static str> {
        (self.permissions == DecisionMode::ApproveForMe
            || self.guardrails == DecisionMode::ApproveForMe
            || self.answers == DecisionMode::ApproveForMe)
            .then_some(
                "Approve for me is active for one or more autonomy categories: a reviewer model evaluates requests and escalates to the user on risk or uncertainty.",
            )
    }

    pub fn goal_reminder(&self) -> Option<String> {
        let goal = self.goal.as_ref()?;
        let text = goal.text.to_utf8().unwrap_or_default();
        if !goal.is_active() {
            return Some(format!(
                "Autonomous goal is {}: {text}",
                goal.status.as_str()
            ));
        }
        Some(
            [
                format!(
                    "Active autonomous goal (iteration {}, noProgress {}/{}): {text}",
                    goal.iteration, goal.no_progress, goal.max_no_progress
                ),
                format!("Execution mode: {}.", self.execution_mode().label()),
                goal.describe(),
                "Keep the full objective and use current files and command output to decide what remains. Run independent work in parallel and continue from edits through verification.".into(),
                "Record reopened work with goal rework, naming the unit and failing evidence. Resolve it only after rerunning its check successfully. Rework does not spend a no-progress attempt.".into(),
                "Complete the active goal and verify its outcome. Resolve routine implementation choices within the authorized scope rather than requesting repeated confirmation.".into(),
                "Preserve actual constraints.".into(),
                "Distinguish explicit user requirements and clarifications from working-agent assumptions; reconcile timed-out or unknown tool effects before retrying.".into(),
                match self.answers {
                    DecisionMode::Manual if goal.set_by_session => "Automatic answering is disabled for this Session and this Session set its own goal, so pending questions wait for the user. Resolve choices yourself from evidence.",
                    DecisionMode::Auto => "Answers are Auto for this Session: pending questions are answered for you, and those answers are this Session's answers. Act on them as given and continue toward the goal.",
                    DecisionMode::ApproveForMe => "Answers are Approve for me for this Session: a reviewer model evaluates pending questions and answers when safe and clear, escalating to the user on risk or uncertainty.",
                    DecisionMode::Manual => "Automatic answering is disabled for this Session. Resolve choices yourself from evidence; the active goal loop may answer pending questions with the Goal agent.",
                }
                .into(),
                "Continue independent work under each category's current mode. Auto approves permission requests and guardrail reviews and answers questions; Approve for me evaluates requests with a reviewer model and escalates to the user on risk or uncertainty; configured deny rules, permission ceilings and native payments still hold. Manual waits for a typed decision. Defer persists until explicitly disabled and retains unresolved requests in the review box. Goals change no category authority.".into(),
                "Only call goal report after you encounter a blocker, try to resolve it yourself, and still cannot make progress.".into(),
                "Do not call goal report for ordinary progress. Open family reviews block completion and pause no-progress charges for reports and repeated rejections. With Defer on, continue independent work without retrying deferred actions or bypassing restart recovery holds.".into(),
                "Active background subagents or shells are unfinished work, not automatic no progress; continue useful independent work or finish the iteration and wait for automatic notification.".into(),
                "Call goal complete only after checking every requirement against authoritative evidence. Named checks must pass after the latest edit in this Session family; when no family review is open, reports and identical completion rejections without intervening work each spend a no-progress attempt. Completion remains your explicit agent-owned decision.".into(),
            ]
            .join("\n"),
        )
    }

    fn active_goal(&self) -> Option<&Goal> {
        self.goal.as_ref().filter(|goal| goal.is_active())
    }

    fn with_goal(&self, goal: Goal) -> Self {
        Self {
            goal: Some(goal),
            ..self.clone()
        }
    }
}

fn encode_goal(goal: &Goal) -> JsonValue {
    let mut object = JsonObject::new();
    object.insert("text".into(), JsonValue::String(goal.text.clone()));
    if let Some(raw) = &goal.raw_text {
        object.insert("rawText".into(), JsonValue::String(raw.clone()));
    }
    object.insert(
        "status".into(),
        JsonValue::String(goal.status.as_str().into()),
    );
    object.insert("iteration".into(), JsonValue::Number(goal.iteration as f64));
    object.insert(
        "noProgress".into(),
        JsonValue::Number(goal.no_progress as f64),
    );
    object.insert(
        "maxNoProgress".into(),
        JsonValue::Number(goal.max_no_progress as f64),
    );
    if let Some(digest) = &goal.last_progress_digest {
        object.insert(
            "lastProgressDigest".into(),
            JsonValue::String(digest.clone()),
        );
    }
    if let Some(phase) = goal.phase {
        object.insert("phase".into(), JsonValue::String(phase.as_str().into()));
    }
    if let Some(wait) = goal.wait {
        object.insert("wait".into(), JsonValue::String(wait.as_str().into()));
    }
    if let Some(rework) = goal.rework {
        object.insert("rework".into(), JsonValue::Number(rework as f64));
    }
    if let Some(open) = &goal.rework_open {
        object.insert("reworkOpen".into(), open.encode());
    }
    if let Some(stalls) = goal.stalls {
        object.insert("stalls".into(), JsonValue::Number(stalls as f64));
    }
    if let Some(failure) = &goal.failure {
        object.insert("failure".into(), failure.encode());
    }
    if let Some(recovery) = &goal.recovery {
        object.insert("recovery".into(), recovery.encode());
    }
    if let Some(supervision) = &goal.supervision {
        object.insert("supervision".into(), supervision.encode());
    }
    if let Some(accepted) = goal.accepted {
        object.insert("accepted".into(), JsonValue::Number(accepted as f64));
    }
    if goal.set_by_session {
        object.insert("setBy".into(), JsonValue::String("session".into()));
    }
    if let Some(text) = &goal.user_text {
        object.insert("userText".into(), JsonValue::String(text.clone()));
    }
    JsonValue::Object(object)
}

const RETIRED_KEYS: [&str; 4] = ["yolo", "autoPermission", "autoGuardrail", "autoAnswer"];

fn decode(value: &JsonValue) -> Option<State> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    if object.get(&"mode".into()) != Some(&JsonValue::String("normal".into()))
        || RETIRED_KEYS
            .iter()
            .any(|key| object.get(&(*key).into()).is_some())
    {
        return None;
    }
    let decision = |key: &str| match object.get(&key.into()) {
        Some(JsonValue::String(value)) => DecisionMode::decode(value.as_str()?),
        _ => None,
    };
    let goal = match object.get(&"goal".into()) {
        None => None,
        Some(value) => Some(decode_goal(value)?),
    };
    let defer = match object
        .get(&"defer".into())
        .or_else(|| object.get(&"sleep".into()))
    {
        None => false,
        Some(JsonValue::Object(_)) => true,
        Some(_) => return None,
    };
    let execution = match object.get(&"execution".into()) {
        None => None,
        Some(JsonValue::String(value)) => Some(ExecutionMode::parse(value.as_str()?)?),
        Some(_) => return None,
    };
    Some(State {
        goal_request: object
            .get(&"goalRequest".into())
            .and_then(GoalRequest::read),
        permissions: decision("permissions")?,
        guardrails: decision("guardrails")?,
        answers: decision("answers")?,
        goal,
        defer,
        execution,
    })
}

fn decode_goal(value: &JsonValue) -> Option<Goal> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    let string = |key: &str| match object.get(&key.into()) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let optional = |key: &str| match object.get(&key.into()) {
        None => Some(None),
        Some(JsonValue::String(value)) => Some(Some(value.clone())),
        Some(_) => None,
    };
    let status = string("status")?;
    Some(Goal {
        text: string("text")?,
        raw_text: optional("rawText")?,
        status: GoalStatus::parse(status.as_str()?)?,
        iteration: integer(object.get(&"iteration".into())?)?,
        no_progress: integer(object.get(&"noProgress".into())?)?,
        max_no_progress: integer(object.get(&"maxNoProgress".into())?).filter(|max| *max > 0)?,
        last_progress_digest: optional("lastProgressDigest")?,
        phase: match optional("phase")? {
            None => None,
            Some(phase) => Some(GoalPhase::parse(phase.as_str()?)?),
        },
        wait: match optional("wait")? {
            None => None,
            Some(wait) => Some(GoalWait::parse(wait.as_str()?)?),
        },
        rework: optional_integer(object, "rework")?,
        stalls: optional_integer(object, "stalls")?,
        rework_open: object
            .get(&"reworkOpen".into())
            .map(Vec::<GoalRework>::decode)
            .transpose()
            .ok()?,
        failure: object
            .get(&"failure".into())
            .map(GoalFailure::decode)
            .transpose()
            .ok()?,
        recovery: object
            .get(&"recovery".into())
            .map(GoalRecovery::decode)
            .transpose()
            .ok()?,
        supervision: object
            .get(&"supervision".into())
            .map(GoalSupervision::decode)
            .transpose()
            .ok()?,
        accepted: optional_integer(object, "accepted")?,
        set_by_session: match optional("setBy")? {
            None => false,
            Some(by) if by.as_str() == Some("session") => true,
            Some(_) => return None,
        },
        user_text: optional("userText")?,
    })
}

fn optional_integer(object: &JsonObject, key: &str) -> Option<Option<u64>> {
    match object.get(&key.into()) {
        None => Some(None),
        Some(value) => integer(value).map(Some),
    }
}

fn integer(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(number)
            if number.is_finite()
                && number.fract() == 0.0
                && (0.0..=9007199254740991.0).contains(number) =>
        {
            Some(*number as u64)
        }
        _ => None,
    }
}
