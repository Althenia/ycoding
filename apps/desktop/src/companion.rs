use crate::presentation::{COMPANION_DOCK_MIN_WIDTH, Presentation, PresentationChange};
use crate::ui::{Page, Read, State};
use crate::workspace::{Activity, FileChange};

#[cfg(any(target_os = "macos", test))]
pub(crate) mod patch;
mod reads;
pub(crate) use reads::{Output, context_report, read, step_cache};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owner {
    pub revision: u64,
    pub generation: u64,
    pub session: String,
}

impl Owner {
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn can_retry_context_report(&self, state: &State) -> bool {
        Self::current(state).as_ref() == Some(self) && matches!(state.chat.context, Read::Failed(_))
    }

    pub(crate) fn current(state: &State) -> Option<Self> {
        if state.page != Page::Chat {
            return None;
        }
        Some(Self {
            revision: state.connection.revision()?,
            generation: state.connection.generation,
            session: state.chat.session.as_ref()?.id.clone(),
        })
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone)]
pub(crate) enum SessionNavigation {
    Parent(String),
    ActivityChild(String),
    ListedChild(String),
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn navigation_intent(
    state: &State,
    owner: &Owner,
    target: SessionNavigation,
) -> Option<crate::ui::Intent> {
    if Owner::current(state).as_ref() != Some(owner)
        || state.chat.selected_session.as_deref() != Some(owner.session.as_str())
    {
        return None;
    }
    let session_id = match target {
        SessionNavigation::Parent(id) => {
            let parent = state.chat.session.as_ref()?.parent_id.as_deref();
            (parent == Some(id.as_str())).then_some(id)?
        }
        SessionNavigation::ActivityChild(id) => {
            let snapshot = state
                .companion
                .as_ref()
                .filter(|data| &data.owner == owner)?;
            let Read::Ready(activity) = &snapshot.activity else {
                return None;
            };
            activity
                .children
                .iter()
                .any(|child| child.session_id == id)
                .then_some(id)?
        }
        SessionNavigation::ListedChild(id) => {
            let page = crate::view::visible(&state.sessions, Some(owner.revision))?;
            page.items
                .iter()
                .any(|row| row.id == id && row.parent_id.as_deref() == Some(owner.session.as_str()))
                .then_some(id)?
        }
    };
    (session_id != owner.session).then_some(crate::ui::Intent::SelectSession {
        revision: owner.revision,
        session_id,
    })
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn policy_intent(
    state: &State,
    owner: &Owner,
    change: crate::ui::SessionManage,
) -> Option<crate::ui::Intent> {
    if Owner::current(state).as_ref() != Some(owner) {
        return None;
    }
    let data = state
        .companion
        .as_ref()
        .filter(|data| &data.owner == owner)?;
    let Read::Ready(context) = &data.context else {
        return None;
    };
    let policy = context.policy.as_ref().ok()?;
    let matches_report = match &change {
        crate::ui::SessionManage::SetDeferral { expected } => policy.deferred == *expected,
        crate::ui::SessionManage::SetExecution {
            expected,
            execution,
        } => {
            expected.is_none_or(|expected| policy.execution == expected)
                && policy.execution != *execution
        }
        crate::ui::SessionManage::StopGoal { text, status } => {
            status != "stopped"
                && policy
                    .goal
                    .as_ref()
                    .is_some_and(|goal| &goal.0 == text && &goal.1 == status)
        }
        crate::ui::SessionManage::CompleteGoal { text, status } => {
            status == "active"
                && policy
                    .goal
                    .as_ref()
                    .is_some_and(|goal| &goal.0 == text && &goal.1 == status)
        }
        crate::ui::SessionManage::SaveAutonomyDefault {
            category, previous, ..
        } => context
            .defaults
            .as_ref()
            .ok()
            .is_some_and(|modes| category.mode(*modes) == *previous),
        crate::ui::SessionManage::ApplyAutonomy { previous, .. } => {
            policy.modes() == Some(*previous)
        }
        crate::ui::SessionManage::SetGoal {
            text,
            previous,
            policy_revision,
        } => {
            state.chat.selected_session.as_ref() == Some(&owner.session)
                && !text.is_empty()
                && text.trim() == text
                && &policy.goal == previous
                && policy.revision == *policy_revision
                && !policy.duplicate_goal(text)
        }
        _ => false,
    };
    if !matches_report {
        return None;
    }
    crate::view::manage_session(state, change).ok()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub owner: Owner,
    pub query: Query,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Query {
    Activity,
    More(String),
    Shell { id: String, cursor: Option<u64> },
    Changes,
    Context,
    Compactions(Vec<String>),
    Accounting(Account),
    ChildContext(String),
    DockProjects(crate::usage::LedgerRange),
    Bridges,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Account {
    Session,
    Recursive,
    Children,
}

impl Account {
    pub(crate) const ALL: [Self; 3] = [Self::Session, Self::Recursive, Self::Children];
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Metric {
    pub value: Option<Section>,
    pub error: Option<String>,
}

impl Metric {
    pub(crate) fn update(
        &mut self,
        result: Result<Option<Section>, crate::workspace::WorkspaceError>,
    ) {
        match result {
            Ok(value) => {
                self.value = value;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChildContext {
    pub report: Option<ContextReport>,
    pub cache: Option<StepCache>,
    pub cost: Option<crate::usage::Spend>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub owner: Owner,
    pub activity: Read<Activity>,
    pub more: Read<()>,
    pub shell: Read<ShellOutput>,
    pub changes: Read<Changes>,
    pub context: Read<Context>,
    pub(crate) compactions: CompactionPages,
    pub(crate) child_context: Option<(String, Read<ChildContext>)>,
    pub(crate) projects: Option<(
        crate::usage::LedgerRange,
        Read<Vec<crate::usage::ReportBar>>,
    )>,
    pub(crate) accounting: [Metric; 3],
    pub(crate) cost_children: Vec<String>,
    latest_autonomy: Option<(u64, serde_json::Value)>,
    pub(crate) policy_pending: bool,
    pub bridges: Read<Vec<Section>>,
}

impl Snapshot {
    pub(crate) fn loaded_children(&self, state: &State) -> Vec<String> {
        let mut ids = Vec::new();
        if let Read::Ready(activity) = &self.activity {
            ids.extend(
                activity
                    .children
                    .iter()
                    .map(|child| child.session_id.clone()),
            );
        }
        if let Read::Ready(rail) = &state.sessions
            && rail.revision == self.owner.revision
        {
            ids.extend(
                rail.value
                    .items
                    .iter()
                    .filter(|row| row.parent_id.as_ref() == Some(&self.owner.session))
                    .map(|row| row.id.clone()),
            );
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub(crate) fn new(owner: Owner) -> Self {
        Self {
            owner,
            activity: Read::Unavailable,
            more: Read::Unavailable,
            shell: Read::Unavailable,
            changes: Read::Unavailable,
            context: Read::Unavailable,
            compactions: CompactionPages::default(),
            child_context: None,
            projects: None,
            accounting: Default::default(),
            cost_children: vec![],
            latest_autonomy: None,
            policy_pending: false,
            bridges: Read::Unavailable,
        }
    }

    pub(crate) fn rebind_owner(&mut self, owner: Owner) {
        if self.owner != owner {
            if self.owner.session != owner.session {
                *self = Self::new(owner);
                return;
            }
            self.compactions = CompactionPages::default();
            self.child_context = None;
            self.projects = None;
            self.owner = owner;
            self.latest_autonomy = None;
            self.policy_pending = true;
            self.more = Read::Unavailable;
        }
    }
    /// Returns true when the open Context needs a new effective-policy snapshot.
    pub(crate) fn observe_autonomy(&mut self, value: Option<&serde_json::Value>) -> bool {
        let open = !matches!(self.context, Read::Unavailable);
        let Some(value) = value else {
            self.latest_autonomy = None;
            self.policy_pending = true;
            return open;
        };
        let event = value.get("event").unwrap_or(value);
        if !matches!(
            event["type"]
                .as_str()
                .or_else(|| event["typeName"].as_str()),
            Some("session.autonomy.updated" | "session.autonomy.updated.1")
        ) {
            return false;
        }
        let data = &event["data"];
        let Some(revision) = data["revision"].as_u64() else {
            return open;
        };
        if data["sessionID"].as_str() != Some(&self.owner.session)
            || self
                .latest_autonomy
                .as_ref()
                .is_some_and(|(prior, _)| *prior >= revision)
        {
            return false;
        }
        self.latest_autonomy = Some((revision, data["state"].clone()));
        if let Read::Ready(context) = &mut self.context
            && let Ok(policy) = &mut context.policy
        {
            if policy.revision >= Some(revision) {
                return false;
            }
            if policy.project(revision, &data["state"]).is_err() {
                return true;
            }
        }
        let refresh = data["effectiveChanged"] == true;
        self.policy_pending |= refresh;
        open && refresh
    }

    pub(crate) fn observe_guardrail(&mut self, value: Option<&serde_json::Value>) -> bool {
        let open = !matches!(self.context, Read::Unavailable);
        let Some(value) = value else {
            return open;
        };
        if !open {
            return false;
        }
        let event = value.get("event").unwrap_or(value);
        if !matches!(
            event["type"]
                .as_str()
                .or_else(|| event["typeName"].as_str()),
            Some(
                "guardrail.replied"
                    | "guardrail.cancelled"
                    | "guardrail.expired"
                    | "session.guardrail.decided"
                    | "session.guardrail.decided.1"
            )
        ) {
            return false;
        }
        let data = &event["data"];
        let family_root = match &self.context {
            Read::Ready(context) => context
                .guardrails
                .as_ref()
                .ok()
                .and_then(|history| history.root.as_deref()),
            _ => None,
        };
        let session = data["sessionID"].as_str();
        let root = data["rootSessionID"].as_str();
        session == Some(self.owner.session.as_str())
            || root == Some(self.owner.session.as_str())
            || family_root
                .is_some_and(|expected| root == Some(expected) || session == Some(expected))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub label: &'static str,
    pub data: Result<crate::ui::DisplayValue, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub completes_goal: bool,
    pub policy: Result<SessionPolicy, String>,
    pub defaults: Result<crate::ui::AutonomyModes, String>,
    pub guardrails: Result<GuardrailHistory, String>,
    pub tasks: Result<Vec<Todo>, String>,
    pub compactions: Result<Compactions, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Todo {
    pub status: String,
    pub content: String,
}

#[cfg(any(target_os = "macos", test))]
impl Todo {
    pub(crate) fn label(&self) -> String {
        match self.status.as_str() {
            "completed" => "✓ Done".into(),
            "in_progress" => "● In progress".into(),
            "pending" => "○ Pending".into(),
            "cancelled" => "× Cancelled".into(),
            other => words(other),
        }
    }

    pub(crate) fn heading(tasks: &[Self]) -> String {
        let done = tasks
            .iter()
            .filter(|task| task.status == "completed")
            .count();
        if tasks.is_empty() {
            "Session tasks".into()
        } else {
            format!("Session tasks · {done} of {} done", tasks.len())
        }
    }
}

/// One page of recorded compactions, oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Compactions {
    pub jobs: Vec<Compaction>,
    pub older: Option<String>,
    pub completed: u64,
    pub completed_elsewhere: u64,
    /// What the whole stored history amounts to, on the newest page only.
    pub original: Option<String>,
}

/// The older page shown in place of the newest one. `places` leads back, one entry for each page
/// opened, and `asked` is where the running or failed read goes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CompactionPages {
    pub places: Vec<String>,
    pub page: Option<Compactions>,
    pub asked: Option<Vec<String>>,
    pub error: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
impl CompactionPages {
    pub(crate) fn older(&self, newest: &Compactions) -> Option<Vec<String>> {
        let place = self.page.as_ref().unwrap_or(newest).older.clone()?;
        Some(self.places.iter().cloned().chain([place]).collect())
    }

    pub(crate) fn newer(&self) -> Option<Vec<String>> {
        let (_, places) = self.places.split_last()?;
        Some(places.to_vec())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Compaction {
    pub trigger: String,
    pub status: String,
    pub code: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
impl Compaction {
    pub(crate) fn line(&self) -> String {
        let mut line = format!("{} · {}", self.trigger, self.status);
        if let Some(code) = &self.code {
            line.push_str(&format!(" · {code}"));
        }
        line
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn words(value: &str) -> String {
    let mut letters = value.chars();
    letters.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(letters)
            .collect::<String>()
            .replace('_', " ")
    })
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn diagnostics(
    report: Option<&ContextReport>,
    cache: Option<&StepCache>,
) -> (String, Vec<(&'static str, String)>) {
    let model = report.map_or_else(
        || "No measured model yet".to_owned(),
        |report| format!("{}/{}", report.provider, report.model),
    );
    let tokens = cache.map_or_else(Vec::new, |cache| {
        vec![
            ("Output", format!("{} tokens", grouped(cache.output))),
            ("Reasoning", format!("{} tokens", grouped(cache.reasoning))),
        ]
    });
    (model, tokens)
}

#[cfg(any(target_os = "macos", test))]
impl Section {
    pub(crate) fn pairs(&self) -> Option<Vec<(String, String)>> {
        use crate::ui::DisplayValue;
        let Ok(DisplayValue::List(rows)) = &self.data else {
            return None;
        };
        rows.iter()
            .map(|row| match row {
                DisplayValue::List(cells) => match cells.as_slice() {
                    [DisplayValue::Text(label), DisplayValue::Text(value)] => {
                        Some((label.clone(), value.clone()))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    pub(crate) fn child_costs(&self) -> Option<Vec<[&str; 3]>> {
        use crate::ui::DisplayValue;
        let Ok(DisplayValue::List(rows)) = &self.data else {
            return None;
        };
        rows.iter()
            .map(|row| match row {
                DisplayValue::List(cells) => match cells.as_slice() {
                    [
                        DisplayValue::Text(session),
                        DisplayValue::Text(cost),
                        DisplayValue::Text(notes),
                    ] => Some([session.as_str(), cost.as_str(), notes.as_str()]),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionPolicy {
    pub configured_modes: Option<crate::ui::AutonomyModes>,
    pub goal: Option<(String, String)>,
    pub goal_accepted: Option<u64>,
    pub goal_request: Option<(String, String, Option<String>)>,
    pub revision: Option<u64>,
    pub permissions: String,
    pub guardrails: String,
    pub answers: String,
    pub deferred: bool,
    pub execution: crate::ui::ExecutionMode,
}

impl SessionPolicy {
    pub(crate) fn duplicate_goal(&self, objective: &str) -> bool {
        let active = self
            .goal
            .as_ref()
            .is_some_and(|(_, status)| status == "active");
        self.goal
            .as_ref()
            .is_some_and(|(text, _)| active && text == objective)
            || self.goal_request.as_ref().is_some_and(|(text, status, _)| {
                text == objective
                    && (matches!(status.as_str(), "accepted" | "generating")
                        || active && status == "active")
            })
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn modes(&self) -> Option<crate::ui::AutonomyModes> {
        crate::ui::AutonomyModes::reported([&self.permissions, &self.guardrails, &self.answers])
    }

    pub(crate) fn goal_accepted_label(&self, pending: bool) -> Option<String> {
        let request_pending = self
            .goal_request
            .as_ref()
            .is_some_and(|(_, status, _)| matches!(status.as_str(), "accepted" | "generating"));
        if pending || (request_pending && self.goal_accepted.is_none()) {
            return Some("Accepted: pending".into());
        }
        self.goal_accepted
            .map(|accepted| format!("Accepted: {}", crate::usage::utc_timestamp(accepted)))
    }

    pub(crate) fn reported(
        value: &serde_json::Value,
    ) -> Result<Self, crate::workspace::WorkspaceError> {
        use crate::workspace::{boolean, field, text};
        let effective = field(value, "effective")?;
        let mode = |key| {
            let mode = text(effective, key)?;
            matches!(mode, "manual" | "approve_for_me" | "auto")
                .then(|| mode.to_owned())
                .ok_or(crate::workspace::INVALID_DATA)
        };
        let execution = match effective.get("execution") {
            None | Some(serde_json::Value::Null) => crate::ui::ExecutionMode::Sandboxed,
            Some(value) => value
                .as_str()
                .and_then(crate::ui::ExecutionMode::parse)
                .ok_or(crate::workspace::INVALID_DATA)?,
        };
        let mut policy = Self {
            configured_modes: None,
            goal: None,
            goal_accepted: None,
            goal_request: None,
            revision: None,
            permissions: mode("permissions")?,
            guardrails: mode("guardrails")?,
            answers: mode("answers")?,
            deferred: boolean(effective, "deferred")?,
            execution,
        };
        policy.set_state(value)?;
        policy.revision = value["revision"].as_u64();
        Ok(policy)
    }

    fn set_state(
        &mut self,
        value: &serde_json::Value,
    ) -> Result<(), crate::workspace::WorkspaceError> {
        use crate::workspace::text;
        let goal_value = value.get("goal").filter(|g| !g.is_null());
        let goal = goal_value
            .map(|g| Ok((text(g, "text")?.into(), text(g, "status")?.into())))
            .transpose()?;
        let goal_accepted = goal_value.and_then(|g| g["accepted"].as_u64());
        let request = value
            .get("goalRequest")
            .filter(|r| !r.is_null())
            .map(|r| {
                Ok((
                    text(r, "text")?.into(),
                    text(r, "status")?.into(),
                    r["failure"].as_str().map(str::to_owned),
                ))
            })
            .transpose()?;
        self.configured_modes = crate::application::session_autonomy_modes(value).ok();
        self.goal = goal;
        self.goal_accepted = goal_accepted;
        self.goal_request = request;
        Ok(())
    }

    fn project(
        &mut self,
        revision: u64,
        state: &serde_json::Value,
    ) -> Result<(), crate::workspace::WorkspaceError> {
        if self.revision < Some(revision) {
            self.set_state(state)?;
            self.revision = Some(revision);
        }
        Ok(())
    }

    pub(crate) fn labels(policy: Option<&Self>) -> (String, &'static str, String) {
        let Some(policy) = policy else {
            return (
                "Goal · Unknown".into(),
                "Unknown",
                "Approval mode unknown".into(),
            );
        };
        let approval =
            if policy.permissions != policy.guardrails || policy.guardrails != policy.answers {
                "Mixed"
            } else {
                match policy.permissions.as_str() {
                    "manual" => "Always Ask",
                    "approve_for_me" => "Approve for me",
                    _ => "Auto",
                }
            };
        let goal = policy.goal.as_ref().map_or("Off", |(_, status)| {
            if status == "active" {
                "Active"
            } else {
                status.as_str()
            }
        });
        let goal = match policy
            .goal_request
            .as_ref()
            .map(|(_, status, _)| status.as_str())
        {
            Some("accepted") => "Accepted",
            Some("generating") => "Generating",
            Some("failed") => "Failed",
            _ => goal,
        };
        (
            format!("Goal · {goal}"),
            approval,
            format!(
                "Approval: {approval} · Permissions {}, guardrails {}, answers {} · Defer {} · Execution {}",
                policy.permissions,
                policy.guardrails,
                policy.answers,
                if policy.deferred { "on" } else { "off" },
                policy.execution.label(),
            ),
        )
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn definitions(&self) -> Vec<(&'static str, String)> {
        let (goal, _, _) = Self::labels(Some(self));
        let mode = |mode: &str| match mode {
            "manual" => "Always Ask",
            "approve_for_me" => "Approve for me",
            _ => "Auto",
        };
        vec![
            ("Goal", goal.trim_start_matches("Goal · ").to_owned()),
            ("Permissions", mode(&self.permissions).to_owned()),
            ("Guardrails", mode(&self.guardrails).to_owned()),
            ("Answers", mode(&self.answers).to_owned()),
            ("Execution", self.execution.label().to_owned()),
            ("Defer", if self.deferred { "On" } else { "Off" }.to_owned()),
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardrailDecisionMaker {
    Manual,
    DecisionModel,
    Coordinator,
}

impl GuardrailDecisionMaker {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "manual" => Some(Self::Manual),
            "decision-model" => Some(Self::DecisionModel),
            "coordinator" => Some(Self::Coordinator),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::DecisionModel => "Automatic · decision model",
            Self::Coordinator => "Coordinator",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GuardrailDecisionFilter {
    #[default]
    All,
    Manual,
    DecisionModel,
    Coordinator,
    Unknown,
}

impl GuardrailDecisionFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Manual,
        Self::DecisionModel,
        Self::Coordinator,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Manual => "Manual",
            Self::DecisionModel => "Decision model",
            Self::Coordinator => "Coordinator",
            Self::Unknown => "Unrecorded",
        }
    }

    pub fn matches(self, decision: &GuardrailDecision) -> bool {
        match self {
            Self::All => true,
            Self::Manual => decision.decided_by == Some(GuardrailDecisionMaker::Manual),
            Self::DecisionModel => {
                decision.decided_by == Some(GuardrailDecisionMaker::DecisionModel)
            }
            Self::Coordinator => decision.decided_by == Some(GuardrailDecisionMaker::Coordinator),
            Self::Unknown => decision.decided_by.is_none(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuardrailHistory {
    pub root: Option<String>,
    pub decisions: Option<Vec<GuardrailDecision>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuardrailDecision {
    pub created: Option<u64>,
    pub outcome: &'static str,
    pub decided_by: Option<GuardrailDecisionMaker>,
    pub rules: Vec<String>,
    pub session: Option<String>,
    pub request: Option<String>,
    pub authority: Option<String>,
    pub confidence: Option<f64>,
    pub source_message: Option<String>,
    pub tool_call: Option<String>,
    pub grades: Vec<(Option<String>, Option<String>)>,
}

impl GuardrailDecision {
    pub fn heading(&self) -> String {
        if self.rules.is_empty() {
            "Rule unrecorded".into()
        } else {
            self.rules.join(", ")
        }
    }

    pub fn scope_line(&self) -> Option<String> {
        self.session
            .as_ref()
            .map(|session| format!("scope {session}"))
    }

    pub fn decided_by_label(&self) -> &'static str {
        self.decided_by
            .map_or("Decision maker unrecorded", GuardrailDecisionMaker::label)
    }
}

impl GuardrailHistory {
    fn reported(value: &serde_json::Value) -> Self {
        use serde_json::Value;
        fn recorded(value: &Value) -> Option<String> {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        }
        fn recorded_list(value: &Value) -> Vec<String> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(recorded)
                .collect()
        }
        Self {
            root: recorded(&value["rootSessionID"]),
            decisions: value["decisions"].as_array().map(|rows| {
                rows.iter()
                    .map(|row| {
                        let reason = row["reason"].as_str();
                        let closed = matches!(reason, Some("expired" | "cancelled"));
                        let decided_by = if closed {
                            None
                        } else {
                            row["decidedBy"]
                                .as_str()
                                .and_then(GuardrailDecisionMaker::parse)
                                .or_else(|| {
                                    (row["actor"].as_str() == Some("coordinator"))
                                        .then_some(GuardrailDecisionMaker::Coordinator)
                                })
                        };
                        GuardrailDecision {
                            outcome: match (reason, row["reply"].as_str()) {
                                (Some("expired"), _) => "Expired · did not run",
                                (Some("cancelled"), _) => "Cancelled · did not run",
                                (_, Some("once")) => "Allowed once",
                                (_, Some("always")) => "Always allowed",
                                (_, Some("reject")) => "Rejected",
                                _ => "Decision unrecorded",
                            },
                            decided_by,
                            created: row["created"].as_u64(),
                            rules: recorded_list(&row["ruleIDs"]),
                            session: recorded(&row["sessionID"]),
                            request: recorded(&row["requestID"]),
                            authority: recorded(&row["authority"]),
                            confidence: row["confidence"].as_f64(),
                            source_message: recorded(&row["source"]["messageID"]),
                            tool_call: recorded(&row["source"]["callID"]),
                            grades: row["grades"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|grade| {
                                    (recorded(&grade["choice"]), recorded(&grade["evidence"]))
                                })
                                .collect(),
                        }
                    })
                    .collect()
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextReport {
    pub used: u64,
    pub estimated_window: bool,
    pub limit: u64,
    pub breakdown: Vec<(&'static str, u64)>,
    pub retained_messages: usize,
    pub model: String,
    pub provider: String,
    pub variant: Option<String>,
    pub stale: Option<&'static str>,
    pub history: Vec<ContextPoint>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextPoint {
    pub step: usize,
    pub used: Option<u64>,
    pub limit: Option<u64>,
    pub time: Option<u64>,
    pub marker: Option<&'static str>,
    pub compaction_tokens: Option<(u64, u64)>,
    pub job_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextCategory {
    pub label: &'static str,
    pub tokens: String,
    pub share: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedMessage {
    pub id: String,
    pub role: String,
    pub summary: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextTranscript {
    pub retained: Vec<RetainedMessage>,
    pub cache: Option<StepCache>,
    pub summarized: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepCache {
    pub uncached_input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub read_reported: bool,
    pub write_reported: bool,
    pub hit_tenths: Option<u16>,
}

/// The newest loaded message whose tool output the current summary replaces in the model context.
pub(crate) fn summarized(items: &[serde_json::Value]) -> Option<String> {
    let index = items.iter().rposition(|item| {
        item["type"] == "compaction" && matches!(item["status"].as_str(), None | Some("completed"))
    })?;
    let covered = match items[index]["boundary"]["messageID"].as_str() {
        Some(boundary) => &items[..=items.iter().position(|item| item["id"] == boundary)?],
        None => &items[..index],
    };
    covered.iter().rfind(|item| {
        item["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "tool"))
    })?["id"]
        .as_str()
        .map(str::to_owned)
}

pub(crate) fn retained_messages(items: &[serde_json::Value]) -> Vec<RetainedMessage> {
    items
        .iter()
        .filter_map(|message| {
            let role = message["type"].as_str()?;
            let summary = match role {
                "user" | "system" | "synthetic" => message["text"].as_str().unwrap_or_default(),
                "shell" => message["command"].as_str().unwrap_or_default(),
                _ => role,
            };
            let summary =
                String::from_utf16_lossy(&summary.encode_utf16().take(160).collect::<Vec<_>>());
            Some(RetainedMessage {
                id: message["id"].as_str()?.to_owned(),
                role: role.to_owned(),
                summary,
            })
        })
        .collect()
}

impl ContextPoint {
    pub(crate) fn is_compaction(&self) -> bool {
        self.marker == Some("Compaction")
    }

    pub(crate) fn detail(&self) -> String {
        let step = self.step;
        if self.is_compaction() && self.used.is_none() {
            return format!("Turn {step} · Compaction · No measurement");
        }
        match (self.used, self.limit) {
            (Some(used), Some(limit)) => {
                let mut detail = format!(
                    "Step {step} · {} of {} tokens",
                    grouped(used),
                    grouped(limit)
                );
                if let Some(time) = self.time {
                    detail.push_str(&format!(" · {}", crate::usage::utc_timestamp(time)));
                }
                if let Some(marker) = self.marker {
                    detail.push_str(&format!(" · {marker}"));
                }
                detail
            }
            _ => format!("Step {step} · No measurement"),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl ContextReport {
    pub(crate) fn window_lines(&self) -> [String; 3] {
        let percent = context_meter(self.used, self.limit).map_or(0, |(_, percent, _)| percent);
        [
            format!(
                "{} of {} tokens used",
                grouped(self.used),
                grouped(self.limit)
            ),
            format!(
                "{} remaining",
                grouped(self.limit.saturating_sub(self.used))
            ),
            format!("{percent}% used"),
        ]
    }

    pub(crate) fn estimated_line(&self) -> Option<String> {
        let total = u64::try_from(self.estimated_tokens()?).ok()?;
        Some(format!("{} estimated input tokens", grouped(total)))
    }

    pub(crate) fn categories(&self) -> Vec<ContextCategory> {
        let Some(total) = self.estimated_tokens() else {
            return Vec::new();
        };
        self.breakdown
            .iter()
            .map(|(label, count)| ContextCategory {
                label,
                tokens: grouped(*count),
                share: format!("{:.1}%", *count as f64 * 100. / total as f64),
            })
            .collect()
    }

    pub(crate) fn history_caption(&self) -> Option<String> {
        let measured = self
            .history
            .iter()
            .filter(|point| point.used.is_some())
            .collect::<Vec<_>>();
        match measured.as_slice() {
            [] => Some(Self::empty_history_caption().into()),
            [point] => Some(point.time.map_or_else(
                || "One measurement".into(),
                |time| format!("One measurement at {}", crate::usage::utc_timestamp(time)),
            )),
            _ => None,
        }
    }

    pub(crate) fn empty_history_caption() -> &'static str {
        "No context measurements yet."
    }

    pub(crate) fn estimated_tokens(&self) -> Option<u128> {
        if self.stale.is_some() {
            return None;
        }
        let total = self
            .breakdown
            .iter()
            .map(|(_, count)| u128::from(*count))
            .sum();
        (total != 0).then_some(total)
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn activity_group(status: &str) -> &'static str {
    match status {
        status if crate::team::is_child_unfinished(status) => "Active",
        "cancelled" | "completed" | "failed" | "lost" => "Done",
        _ => "Other reported states",
    }
}

#[cfg(test)]
#[test]
fn activity_groups_use_reported_task_states() {
    assert_eq!(activity_group("waiting"), "Active");
    assert_eq!(activity_group("cancelling"), "Active");
    assert_eq!(activity_group("completed"), "Done");
    assert_eq!(activity_group("failed"), "Done");
    assert_eq!(activity_group("lost"), "Done");
    assert_eq!(activity_group("unknown"), "Other reported states");
    assert_eq!(activity_group("idle"), "Other reported states");
}

#[derive(Clone, Debug, PartialEq)]
pub struct Changes {
    pub turns: Vec<Turn>,
    pub partial: bool,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn captured_diff_scope<'a>(
    files: &'a [FileChange],
    selected: Option<&str>,
    single: bool,
) -> (Option<&'a str>, &'a [FileChange]) {
    let selection = files
        .iter()
        .find(|file| Some(file.path.as_str()) == selected)
        .or(files.first());
    let patches: &[FileChange] = if single {
        selection.map_or(&[], std::slice::from_ref)
    } else {
        files
    };
    (selection.map(|file| file.path.as_str()), patches)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn full_diff_navigation_width(
    view: crate::presentation::DiffView,
    available: f32,
) -> f32 {
    use crate::presentation::DiffView;

    match view {
        DiffView::Auto => (available * 0.22).max(144.),
        DiffView::Split => 220.,
        DiffView::Unified => 240.,
    }
    .min(available.max(0.))
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn captured_patch_index(
    files: &[FileChange],
    selection: Option<&str>,
    single: bool,
) -> Option<usize> {
    let (selected, patches) = captured_diff_scope(files, selection, single);
    patches
        .iter()
        .position(|file| Some(file.path.as_str()) == selected)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub id: String,
    pub kind: String,
    pub files: Vec<FileChange>,
}

#[cfg(any(target_os = "macos", test))]
impl Turn {
    pub(crate) fn label(&self, number: usize) -> String {
        let subject = self
            .files
            .iter()
            .filter_map(|file| file.path.rsplit(['/', '\\']).next())
            .find(|name| !name.trim().is_empty() && *name != self.id)
            .unwrap_or(match self.kind.as_str() {
                "user" => "User",
                "assistant" => "Assistant",
                _ => "Synthetic",
            });
        format!("Turn {number} · {}", crate::view::safe_text(subject))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellOutput {
    pub id: String,
    pub owner: String,
    pub command: String,
    pub directory: String,
    pub status: String,
    pub pid: Option<u64>,
    pub exit: Option<u64>,
    pub started: u64,
    pub completed: Option<u64>,
    pub output: String,
    pub cursor: u64,
    pub size: u64,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tab {
    Activity,
    Review,
    Running,
    Changes,
    #[default]
    Context,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Review => "Review",
            Self::Running => "Running",
            Self::Changes => "Changes",
            Self::Context => "Context",
        }
    }

    pub fn tabs(running: bool) -> Vec<Self> {
        [
            Self::Activity,
            Self::Review,
            Self::Running,
            Self::Changes,
            Self::Context,
        ]
        .into_iter()
        .filter(|tab| running || *tab != Self::Running)
        .collect()
    }

    pub fn new_chat_text(self) -> &'static str {
        match self {
            Self::Activity | Self::Running => "Activity is available after a Session starts.",
            Self::Review => "Review is available after a Session starts.",
            Self::Changes => "No Session changes are available yet.",
            Self::Context => "Context is not reported until a response is available.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Companion {
    pub open: bool,
    pub tab: Tab,
}

impl Companion {
    pub fn startup(presentation: &Presentation, window_width: f64) -> Self {
        Self {
            open: presentation.startup_companion_open(window_width),
            tab: Tab::Context,
        }
    }

    pub fn docked(window_width: f64) -> bool {
        window_width >= COMPANION_DOCK_MIN_WIDTH
    }

    pub fn set_open(&mut self, open: bool) -> PresentationChange {
        self.open = open;
        PresentationChange::Companion(open)
    }

    pub fn toggle(&mut self) -> PresentationChange {
        self.set_open(!self.open)
    }

    pub fn show(&mut self, tab: Tab) -> PresentationChange {
        self.tab = tab;
        self.set_open(true)
    }

    pub fn context(&mut self) -> PresentationChange {
        let closing = self.open && self.tab == Tab::Context;
        self.tab = Tab::Context;
        self.set_open(!closing)
    }

    pub fn select(&mut self, tab: Tab, running: bool) -> bool {
        if !Tab::tabs(running).contains(&tab) {
            return false;
        }
        self.tab = tab;
        true
    }

    pub fn visible_tab(&self, running: bool) -> Tab {
        if self.tab == Tab::Running && !running {
            Tab::Activity
        } else {
            self.tab
        }
    }

    pub fn toggle_label(&self) -> &'static str {
        if self.open {
            "Close Session companion"
        } else {
            "Open Session companion"
        }
    }
}

pub fn context_label(used: u64, limit: u64) -> String {
    if limit == 0 {
        return "Unknown".into();
    }
    format!(
        "{} · {}%",
        compact(used),
        (used as f64 * 100.0 / limit as f64).round() as u64
    )
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ContextLevel {
    Normal,
    Warning,
    Danger,
}

/// The reported percentage can exceed 100, while the painted ring stays full.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn context_meter(used: u64, limit: u64) -> Option<(f64, u64, ContextLevel)> {
    if limit == 0 {
        return None;
    }
    let fraction = used as f64 / limit as f64;
    let level = if fraction >= 0.9 {
        ContextLevel::Danger
    } else if fraction >= 0.7 {
        ContextLevel::Warning
    } else {
        ContextLevel::Normal
    };
    Some((fraction.min(1.), (fraction * 100.).round() as u64, level))
}

pub(crate) fn compact(value: u64) -> String {
    let (scaled, suffix) = match value {
        0..1_000 => return value.to_string(),
        1_000..1_000_000 => (value as f64 / 1_000.0, "K"),
        1_000_000..1_000_000_000 => (value as f64 / 1_000_000.0, "M"),
        _ => (value as f64 / 1_000_000_000.0, "B"),
    };
    let text = format!("{scaled:.1}");
    format!("{}{suffix}", text.strip_suffix(".0").unwrap_or(&text))
}

fn grouped(value: u64) -> String {
    ycoding_client::wording::grouped(value)
}

pub(crate) fn child_cost_failure(count: usize, cause: &str) -> String {
    format!("Could not load costs for {count} child tasks: {cause}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::CompanionLaunch;
    use crate::ui;

    #[test]
    fn paused_task_is_active_and_keeps_its_reported_state() {
        assert_eq!(words("paused"), "Paused");
        assert_eq!(activity_group("unpaused"), "Other reported states");
        assert_eq!(activity_group("paused"), "Active");
    }

    #[test]
    fn child_context_stays_bound_to_the_current_activity_and_owner() {
        let owner = Owner {
            revision: 7,
            generation: 2,
            session: "parent".into(),
        };
        let mut snapshot = Snapshot::new(owner.clone());
        let child = |id: &str| crate::workspace::Child {
            run: None,
            session_id: id.into(),
            title: "Same name".into(),
            status: "running".into(),
            agent: None,
            model: None,
            provider: None,
            variant: None,
            profile: None,
            created: None,
            updated: None,
            progress: None,
            question: None,
            background: true,
        };
        let activity = |children| Activity {
            children,
            shells: Vec::new(),
            total: 2,
            active_total: 2,
            subagent_next: None,
            unattributed_shell_count: 0,
        };
        snapshot.finish(Output::Activity(Ok(activity(vec![child("a"), child("b")]))));
        let a = Query::ChildContext("a".into());
        let b = Query::ChildContext("b".into());
        assert!(!snapshot.begin(&Query::ChildContext("stranger".into())));
        assert!(snapshot.begin(&a));
        assert!(snapshot.begin(&b));
        snapshot.finish(Output::ChildContext(
            "a".into(),
            Err(crate::workspace::INVALID_DATA),
        ));
        assert!(matches!(snapshot.child_context.as_ref(), Some((id, Read::Loading)) if id == "b"));
        snapshot.finish(Output::Activity(Ok(activity(vec![child("a")]))));
        snapshot.finish(Output::ChildContext(
            "b".into(),
            Err(crate::workspace::INVALID_DATA),
        ));
        assert!(snapshot.child_context.is_none());
        assert!(snapshot.begin(&a));
        snapshot.rebind_owner(Owner {
            revision: 8,
            ..owner
        });
        assert!(snapshot.child_context.is_none());
        assert_eq!(snapshot.projects, None);
    }

    #[test]
    fn project_report_is_independent_of_child_and_accounting_read_slots() {
        let projects = Query::DockProjects(crate::usage::LedgerRange::Days7);
        let child = Query::ChildContext("a".into());
        let mut slots = vec![
            Query::Activity.slot(),
            Query::Shell {
                id: "s".into(),
                cursor: None,
            }
            .slot(),
            Query::Changes.slot(),
            Query::Context.slot(),
            Query::Compactions(vec![]).slot(),
            Query::Bridges.slot(),
            child.slot(),
            projects.slot(),
        ];
        slots.extend(Account::ALL.map(|account| Query::Accounting(account).slot()));
        slots.sort_unstable();
        assert_eq!(slots, (0..Query::SLOTS).collect::<Vec<_>>());
        let mut snapshot = Snapshot::new(Owner {
            revision: 7,
            generation: 2,
            session: "owner".into(),
        });
        assert!(snapshot.begin(&projects));
        assert!(snapshot.begin(&Query::DockProjects(crate::usage::LedgerRange::Weeks4)));
        snapshot.finish(Output::DockProjects(
            crate::usage::LedgerRange::Days7,
            Ok(Vec::new()),
        ));
        assert_eq!(
            snapshot.projects,
            Some((crate::usage::LedgerRange::Weeks4, Read::Loading))
        );
    }

    #[test]
    fn executor_navigation_uses_current_reported_parent_and_children() {
        fn row(id: &str, parent: Option<&str>) -> crate::ui::SessionRow {
            crate::ui::SessionRow {
                id: id.into(),
                title: id.into(),
                directory: None,
                parent_id: parent.map(str::to_owned),
                origin: None,
                activity: 0,
                archived: false,
                removed: false,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: false,
                waiting: false,
            }
        }

        let mut state = State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        state.page = Page::Chat;
        state.chat.selected_session = Some("ses_child".into());
        state.chat.session = Some(row("ses_child", Some("ses_parent")));
        let owner = Owner::current(&state).unwrap();
        let parent = || SessionNavigation::Parent("ses_parent".into());
        assert!(matches!(
            navigation_intent(&state, &owner, parent()),
            Some(crate::ui::Intent::SelectSession { revision: 7, session_id })
                if session_id == "ses_parent"
        ));
        assert!(
            navigation_intent(
                &state,
                &owner,
                SessionNavigation::Parent("ses_other".into())
            )
            .is_none()
        );

        state.sessions = Read::Ready(crate::ui::AtRevision {
            revision: 7,
            value: crate::ui::SessionPage {
                items: vec![
                    row("ses_listed", Some("ses_child")),
                    row("ses_other", Some("ses_parent")),
                ],
                next: Some("later".into()),
            },
        });
        let listed = || SessionNavigation::ListedChild("ses_listed".into());
        assert!(navigation_intent(&state, &owner, listed()).is_some());
        assert!(
            navigation_intent(
                &state,
                &owner,
                SessionNavigation::ListedChild("ses_other".into())
            )
            .is_none()
        );
        assert!(
            navigation_intent(
                &state,
                &owner,
                SessionNavigation::ActivityChild("ses_listed".into())
            )
            .is_none()
        );
        let mut snapshot = Snapshot::new(owner.clone());
        snapshot.activity = Read::Ready(Activity {
            children: vec![crate::workspace::Child {
                run: None,
                session_id: "ses_active".into(),
                title: "Active child".into(),
                status: "running".into(),
                agent: None,
                model: None,
                provider: None,
                variant: None,
                profile: None,
                created: None,
                updated: None,
                progress: None,
                question: None,
                background: true,
            }],
            shells: Vec::new(),
            total: 2,
            active_total: 1,
            subagent_next: Some("next".into()),
            unattributed_shell_count: 0,
        });
        assert_eq!(
            snapshot.loaded_children(&state),
            ["ses_active", "ses_listed"]
        );
        if let Read::Ready(rail) = &mut state.sessions {
            rail.value.items.push(row("ses_active", Some("ses_child")));
        }
        assert_eq!(
            snapshot.loaded_children(&state),
            ["ses_active", "ses_listed"]
        );
        if let Read::Ready(rail) = &mut state.sessions {
            rail.revision = 6;
        }
        assert_eq!(snapshot.loaded_children(&state), ["ses_active"]);
        state.companion = Some(snapshot);
        let active = || SessionNavigation::ActivityChild("ses_active".into());
        assert!(matches!(
            navigation_intent(&state, &owner, active()),
            Some(crate::ui::Intent::SelectSession { revision: 7, session_id })
                if session_id == "ses_active"
        ));
        state.chat.selected_session = Some("ses_other".into());
        assert!(navigation_intent(&state, &owner, parent()).is_none());
        assert!(navigation_intent(&state, &owner, active()).is_none());
        state.chat.selected_session = Some("ses_child".into());
        state.connection.generation += 1;
        assert!(navigation_intent(&state, &owner, parent()).is_none());
        assert!(navigation_intent(&state, &owner, listed()).is_none());
    }

    #[test]
    fn goal_progress_survives_duplicate_replay_and_an_older_context_reply() {
        use serde_json::json;
        let mut data = Snapshot::new(Owner {
            revision: 1,
            generation: 1,
            session: "ses_one".into(),
        });
        assert!(data.begin(&Query::Context));
        let state = json!({"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual",
            "goalRequest":{"text":"Check parser","status":"generating","generation":1,"maxNoProgress":3}});
        let event = |id: &str, revision: u64| json!({"type":"session.autonomy.updated","data":{"sessionID":id,"state":state,"revision":revision}});
        for (id, revision) in [
            ("ses_one", 5),
            ("ses_one", 5),
            ("ses_one", 3),
            ("ses_other", 6),
        ] {
            assert!(!data.observe_autonomy(Some(&event(id, revision))));
        }
        let older = json!({"revision":4,"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual",
            "effective":{"permissions":"manual","guardrails":"manual","answers":"manual","deferred":false}});
        data.finish(Output::Context(Ok(Context {
            completes_goal: true,
            policy: Ok(SessionPolicy::reported(&older).unwrap()),
            defaults: Err(String::new()),
            guardrails: Err(String::new()),
            tasks: Ok(vec![]),
            compactions: Ok(Compactions::default()),
        })));
        let Read::Ready(context) = &data.context else {
            panic!("Context missing")
        };
        let policy = context.policy.as_ref().unwrap();
        assert_eq!(policy.revision, Some(5));
        assert_eq!(SessionPolicy::labels(Some(policy)).0, "Goal · Generating");
        assert!(data.observe_autonomy(None));
    }

    #[test]
    fn context_policy_footer_matches_exact_bun_labels() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/context-policy-journey.json"
        ))
        .unwrap();
        for fixture in rows {
            let input = &fixture["input"];
            let policy = (!input.is_null()).then(|| SessionPolicy::reported(input).unwrap());
            let (goal, approval, detail) = SessionPolicy::labels(policy.as_ref());
            assert_eq!(Some(goal.as_str()), fixture["goal"].as_str());
            assert_eq!(Some(approval), fixture["approval"].as_str());
            assert_eq!(Some(detail.as_str()), fixture["detail"].as_str());
        }
        assert!(
            SessionPolicy::reported(&serde_json::json!({"effective":{"permissions":"manual"}}))
                .is_err()
        );
    }

    #[test]
    fn execution_mode_and_goal_accepted_are_reported_and_fenced() {
        use serde_json::json;
        let default_policy = SessionPolicy::reported(&json!({
            "effective": {
                "permissions": "manual",
                "guardrails": "manual",
                "answers": "manual",
                "deferred": false
            }
        }))
        .unwrap();
        assert_eq!(
            default_policy.execution,
            crate::ui::ExecutionMode::Sandboxed
        );
        assert_eq!(default_policy.goal_accepted_label(false), None);
        assert_eq!(
            default_policy.goal_accepted_label(true).as_deref(),
            Some("Accepted: pending")
        );

        let full = SessionPolicy::reported(&json!({
            "goal": {
                "text": "Ship release",
                "status": "active",
                "accepted": 1_700_000_000_000u64
            },
            "effective": {
                "permissions": "auto",
                "guardrails": "auto",
                "answers": "auto",
                "deferred": false,
                "execution": "full_access"
            }
        }))
        .unwrap();
        assert_eq!(full.execution, crate::ui::ExecutionMode::FullAccess);
        assert_eq!(full.goal_accepted, Some(1_700_000_000_000));
        assert_eq!(
            full.goal_accepted_label(false).as_deref(),
            Some("Accepted: 2023-11-14 22:13:20 UTC")
        );
        assert!(
            SessionPolicy::reported(&json!({
                "effective": {
                    "permissions": "manual",
                    "guardrails": "manual",
                    "answers": "manual",
                    "deferred": false,
                    "execution": "unconfined"
                }
            }))
            .is_err()
        );

        let approve_for_me = SessionPolicy::reported(&json!({
            "permissions": "approve_for_me",
            "guardrails": "approve_for_me",
            "answers": "approve_for_me",
            "effective": {
                "permissions": "approve_for_me",
                "guardrails": "approve_for_me",
                "answers": "approve_for_me",
                "deferred": false,
                "execution": "sandboxed"
            }
        }))
        .unwrap();
        assert_eq!(
            approve_for_me.modes(),
            Some(crate::ui::AutonomyModes([
                crate::ui::Autonomy::ApproveForMe,
                crate::ui::Autonomy::ApproveForMe,
                crate::ui::Autonomy::ApproveForMe,
            ]))
        );
        let (_, approval, detail) = SessionPolicy::labels(Some(&approve_for_me));
        assert_eq!(approval, "Approve for me");
        assert!(detail.contains(
            "Permissions approve_for_me, guardrails approve_for_me, answers approve_for_me"
        ));
    }

    #[test]
    fn full_changes_keeps_file_selection_and_applies_selected_only() {
        let files: Vec<FileChange> = serde_json::from_str(include_str!(
            "../tests/fixtures/context-captured-files.json"
        ))
        .unwrap();
        let (selected, patches) = captured_diff_scope(&files, None, false);
        assert_eq!(selected, Some("a.ts"));
        assert_eq!(patches, files);
        let (selected, patches) = captured_diff_scope(&files, Some("b.ts"), false);
        assert_eq!(selected, Some("b.ts"));
        assert_eq!(patches, files);
        let (selected, patches) = captured_diff_scope(&files, selected, true);
        assert_eq!(selected, Some("b.ts"));
        assert_eq!(patches, &files[1..]);
        let (selected, patches) = captured_diff_scope(&files[..1], selected, true);
        assert_eq!(selected, Some("a.ts"));
        assert_eq!(patches, &files[..1]);
        assert_eq!(captured_diff_scope(&[], selected, true), (None, &[][..]));
    }

    #[test]
    fn full_changes_anchors_the_visible_patch_and_reflows_around_the_file_list() {
        use crate::presentation::DiffView::{Auto, Split, Unified};

        let files: Vec<FileChange> = serde_json::from_str(include_str!(
            "../tests/fixtures/context-captured-files.json"
        ))
        .unwrap();
        assert_eq!(captured_patch_index(&files, Some("b.ts"), false), Some(1));
        assert_eq!(captured_patch_index(&files, Some("b.ts"), true), Some(0));
        assert_eq!(
            captured_patch_index(&files[..1], Some("b.ts"), false),
            Some(0)
        );
        assert_eq!(captured_patch_index(&[], Some("b.ts"), false), None);
        assert_eq!(full_diff_navigation_width(Unified, 900.), 240.);
        assert_eq!(full_diff_navigation_width(Split, 900.), 220.);
        assert_eq!(full_diff_navigation_width(Auto, 600.), 144.);
        assert_eq!(full_diff_navigation_width(Auto, 1000.), 220.);
        let patch_width = |width| width - full_diff_navigation_width(Auto, width);
        assert!(!Auto.uses_split(patch_width(900.)));
        assert!(Auto.uses_split(patch_width(1000.)));
    }

    #[test]
    fn changes_turn_scope_uses_captured_subject_or_ordinal_and_kind() {
        let mut turn = Turn {
            id: "msg_internal".into(),
            kind: "user".into(),
            files: Vec::new(),
        };
        assert_eq!(turn.label(1), "Turn 1 · User");
        turn.files.push(FileChange {
            latest_only: false,
            path: "book/Illustrated guide cover and inside panel captions".into(),
            patch: String::new(),
            additions: 0,
            deletions: 0,
        });
        assert_eq!(
            turn.label(3),
            "Turn 3 · Illustrated guide cover and inside panel captions"
        );
    }

    #[test]
    fn context_usage_summary_keeps_session_totals_cost_coverage_and_missing_data_distinct() {
        use serde_json::json;

        let usage = Section::usage(Ok(json!({
            "scope":"session", "physical":3, "logical":3,
            "tokens":{"input":40000.0,"output":15000,"reasoning":9000,
                "cache":{"read":59000,"write":1000}},
            "cost":1.2, "models":[{"cost":1.2},{}]
        })));
        assert_eq!(usage.label, "Session usage");
        let pairs = |rows: &[(&str, &str)]| {
            Some(
                rows.iter()
                    .map(|(label, value)| ((*label).to_owned(), (*value).to_owned()))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            usage.pairs(),
            pairs(&[
                ("Reported tokens", "124,000"),
                ("Recorded cost", "$1.20 recorded"),
            ])
        );
        let missing = Section::usage(Ok(json!({"scope":"session"})));
        assert_eq!(
            missing.pairs(),
            pairs(&[("Recorded cost", "No recorded cost")])
        );
        let mut summary = json!({
            "scope":"session", "physical":1, "logical":1, "helpers":0, "fallback":0, "continued":0,
            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}
        });
        assert_eq!(Section::usage(Ok(summary.clone())).data, missing.data);
        summary["cacheReadReported"] = json!(true);
        summary["cost"] = json!(0.0);
        assert_eq!(
            Section::usage(Ok(summary)).pairs(),
            pairs(&[("Reported tokens", "0"), ("Recorded cost", "$0.00")])
        );
        assert!(
            Section::usage(Err(crate::workspace::INVALID_DATA))
                .data
                .is_err()
        );
    }

    mod workspace_support {
        use crate as ycoding_desktop;
        include!("../tests/workspace_support/mod.rs");
    }

    #[compio::test]
    async fn context_read_keeps_no_wire_keys_or_epoch_values_for_the_inspector() {
        use serde_json::json;
        use workspace_support::{Script, get, operation, request_data, success};
        let script = Script::new(|request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "session.todo.list" => json!({"data":[
                        {"content":"Gather captions","status":"completed","priority":"high"}
                    ]}),
                    "session.compaction.list" => json!({"data":{
                        "data":[{"jobID":"cmp_synthetic","trigger":"mandatory","status":"failed",
                            "created":1765900000000_u64,"code":"provider_failed"}],
                        "truncated":false,"completedBefore":3,
                        "completedCount":3,"totalSavedTokens":0
                    }}),
                    _ => return Err(crate::client::ClientError::Unavailable),
                };
                Ok(success(request, data))
            })
        });
        let workspace = crate::workspace::Workspace::default();
        workspace.connect(2, script.clone()).unwrap();
        let owner = Owner {
            revision: 2,
            generation: 1,
            session: "ses_synthetic".into(),
        };
        let mut snapshot = Snapshot::new(owner.clone());
        let request = Request {
            owner,
            query: Query::Context,
        };
        snapshot.finish(read(&workspace, &request, &snapshot, vec![]).await);
        let Read::Ready(context) = &snapshot.context else {
            panic!("Context did not load: {:?}", snapshot.context)
        };
        let shown = format!("{context:?}");
        for key in [
            "completedBefore",
            "jobID",
            "cmp_synthetic",
            "totalSavedTokens",
        ] {
            assert!(!shown.contains(key), "{key} reaches the inspector: {shown}");
        }
        assert!(
            !shown
                .split(|c: char| !c.is_ascii_digit())
                .any(|digits| digits.len() >= 10),
            "epoch milliseconds reach the inspector: {shown}"
        );
        assert!(
            shown.contains("Gather captions") && shown.contains("provider_failed"),
            "{shown}"
        );
        let session =
            ycoding_protocol::domain_json::Domain::Text("ses_synthetic".encode_utf16().collect());
        for call in script.calls() {
            let name = operation(&call).diagnostic_name.as_str();
            assert_ne!(
                name, "session.diagnostics",
                "the inspector shows no raw diagnostics"
            );
            if name.starts_with("session.") {
                assert_eq!(
                    get(get(&request_data(&call), "params"), "sessionID"),
                    &session
                );
            }
        }
    }

    #[compio::test]
    async fn every_one_of_2350_compactions_is_reached_page_by_page_and_back() {
        use serde_json::json;
        use workspace_support::{Script, get, json_domain, operation, request_data, success};
        use ycoding_protocol::{domain_json, v5};
        const TOTAL: usize = 2_350;
        let refusal = |request: v5::Request, name: &str, message: &str| {
            let type_name = format!("ycoding.v5.{name}");
            let mut fields = json!({"_tag":name,"message":message});
            if name == "InvalidRequestError" {
                fields["kind"] = json!("Body");
            }
            v5::Result {
                request_id: request.request_id.clone(),
                operation_id: request.operation_id,
                settlement: operation(&request).settlement,
                outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                    payload: domain_json::encode(&type_name, &json_domain(fields), 1024).unwrap(),
                    type_name,
                })),
            }
        };
        let gone = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let refused = gone.clone();
        let read_from = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(TOTAL));
        let served = read_from.clone();
        let mut script = Script::new(move |request| {
            let refused = refused.clone();
            let served = served.clone();
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name.as_str(),
                    "session.compaction.list"
                );
                let sent = request_data(&request);
                let query = crate::workspace::from_domain(get(&sent, "query").clone());
                assert_eq!(query["limit"].as_f64(), Some(100.0));
                let left = refused.load(std::sync::atomic::Ordering::Relaxed);
                if left > 0 {
                    refused.store(left - 1, std::sync::atomic::Ordering::Relaxed);
                    return Ok(if left == 2 {
                        refusal(request, "InvalidRequestError", "cursor is invalid")
                    } else {
                        refusal(request, "ServiceUnavailableError", "busy")
                    });
                }
                let end = query["before"]
                    .as_str()
                    .map_or(TOTAL, |place| place.parse().unwrap());
                let start = end.saturating_sub(100);
                served.store(start, std::sync::atomic::Ordering::Relaxed);
                let metrics = json!({"excludedMessages":1,"excludedParts":0,
                    "inputTokens":100,"retainedTokens":40});
                let jobs = (start..end)
                    .map(|at| {
                        json!({"jobID":format!("cmp_{at}"),"trigger":"mandatory",
                            "status":"completed","created":at,"metrics":metrics})
                    })
                    .collect::<Vec<_>>();
                let mut data = json!({"data":jobs,"truncated":start > 0,
                    "completedBefore":TOTAL - (end - start),"completedCount":TOTAL,
                    "totalSavedTokens":60 * TOTAL});
                if start > 0 {
                    data["older"] = json!(start.to_string());
                }
                if query["original"] == true {
                    data["original"] = json!({"messages":9,"estimatedTokens":90,
                        "earliestMessageID":"msg_first","complete":true});
                }
                Ok(success(request, json!({"data":data})))
            })
        });
        std::sync::Arc::get_mut(&mut script)
            .unwrap()
            .matching_contract = true;
        let workspace = crate::workspace::Workspace::default();
        workspace.connect(2, script).unwrap();
        let owner = Owner {
            revision: 2,
            generation: 1,
            session: "ses_synthetic".into(),
        };
        let mut snapshot = Snapshot::new(owner.clone());
        snapshot.context = Read::Ready(Context {
            completes_goal: true,
            policy: Err("not reported".into()),
            defaults: Err("not reported".into()),
            guardrails: Err("not reported".into()),
            tasks: Ok(vec![]),
            compactions: Err("not read".into()),
        });
        let newest = |snapshot: &Snapshot| {
            let Read::Ready(context) = &snapshot.context else {
                panic!("Context is gone")
            };
            context.compactions.clone().unwrap()
        };
        let first = || read_from.load(std::sync::atomic::Ordering::Relaxed);
        let step = async |snapshot: &mut Snapshot, places: Vec<String>| {
            let request = Request {
                owner: owner.clone(),
                query: Query::Compactions(places),
            };
            assert!(snapshot.begin(&request.query));
            assert!(!snapshot.begin(&request.query));
            let output = read(&workspace, &request, snapshot, vec![]).await;
            snapshot.finish(output);
        };
        step(&mut snapshot, vec![]).await;
        assert!(
            newest(&snapshot)
                .original
                .unwrap()
                .starts_with("Whole history: 9 messages")
        );
        let mut seen = newest(&snapshot).jobs.len();
        let mut firsts = vec![first()];
        while let Some(places) = snapshot.compactions.older(&newest(&snapshot)) {
            step(&mut snapshot, places).await;
            let page = snapshot.compactions.page.as_ref().unwrap();
            assert_eq!(page.completed_elsewhere + page.jobs.len() as u64, 2_350);
            seen += page.jobs.len();
            firsts.push(first());
        }
        assert_eq!((seen, first()), (TOTAL, 0));
        firsts.pop();
        while let Some(places) = snapshot.compactions.newer() {
            step(&mut snapshot, places).await;
            assert_eq!(Some(first()), firsts.pop());
        }
        assert!(firsts.is_empty() && snapshot.compactions.page.is_none());

        let places = snapshot.compactions.older(&newest(&snapshot)).unwrap();
        gone.store(2, std::sync::atomic::Ordering::Relaxed);
        step(&mut snapshot, places).await;
        assert!(snapshot.compactions.error.is_some());
        assert_eq!(first(), 2_250);
        let retry = snapshot.compactions.asked.clone().unwrap();
        assert!(retry.is_empty());
        step(&mut snapshot, retry).await;
        assert_eq!(snapshot.compactions, CompactionPages::default());
        let places = snapshot.compactions.older(&newest(&snapshot)).unwrap();
        step(&mut snapshot, places).await;
        assert_eq!(first(), 2_150);
    }

    #[test]
    fn context_sections_read_as_plain_words_without_wire_keys_or_epoch_values() {
        use serde_json::json;

        let tasks = reads::todos(&json!([
            {"id":"todo_1","content":"Gather captions","status":"completed","priority":"high"},
            {"id":"todo_2","content":"Check every foldout","status":"in_progress","priority":"medium"},
            {"id":"todo_3","content":"Print","status":"cancelled","priority":"low"}
        ]))
        .unwrap();
        let compactions = reads::compactions(&json!({
            "data":[
                {"jobID":"cmp_1","trigger":"auto","status":"completed",
                    "time":{"created":1765900000000_u64,"completed":1765900004000_u64}},
                {"jobID":"cmp_2","trigger":"manual","status":"failed","code":"provider_error",
                    "time":{"created":1765900100000_u64}}
            ],
            "completedCount":1,"completedBefore":0
        }))
        .unwrap()
        .jobs;
        let policy = SessionPolicy::reported(&json!({
            "revision":3,"mode":"normal",
            "effective":{"permissions":"approve_for_me","guardrails":"manual","answers":"auto",
                "deferred":true,"execution":"full_access"}
        }))
        .unwrap();
        let report = ContextReport {
            used: 1,
            estimated_window: false,
            limit: 2,
            breakdown: vec![],
            retained_messages: 0,
            model: "illustration".into(),
            provider: "synthetic".into(),
            variant: None,
            stale: None,
            history: vec![],
        };
        let cache = StepCache {
            uncached_input: 8000,
            output: 620,
            reasoning: 1200,
            cache_read: 0,
            cache_write: 0,
            read_reported: false,
            write_reported: false,
            hit_tenths: None,
        };
        let (model, tokens) = diagnostics(Some(&report), Some(&cache));
        let mut shown = vec![Todo::heading(&tasks), model.clone()];
        shown.extend(
            tasks
                .iter()
                .flat_map(|task| [task.label(), task.content.clone()]),
        );
        shown.extend(compactions.iter().map(Compaction::line));
        shown.extend(
            policy
                .definitions()
                .into_iter()
                .chain(tokens.clone())
                .flat_map(|(label, value)| [label.to_owned(), value]),
        );
        for line in &shown {
            let camel = line
                .as_bytes()
                .windows(2)
                .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase());
            let epoch = line
                .split(|c: char| !c.is_ascii_digit())
                .any(|digits| digits.len() >= 10);
            assert!(
                !camel && !epoch && !line.contains('{') && !line.contains('"'),
                "{line}"
            );
        }
        assert_eq!(Todo::heading(&tasks), "Session tasks · 1 of 3 done");
        assert_eq!(
            tasks.iter().map(Todo::label).collect::<Vec<_>>(),
            ["✓ Done", "● In progress", "× Cancelled"]
        );
        assert_eq!(
            compactions.iter().map(Compaction::line).collect::<Vec<_>>(),
            ["auto · completed", "manual · failed · provider_error"]
        );
        assert_eq!(model, "synthetic/illustration");
        assert_eq!(
            tokens,
            [
                ("Output", "620 tokens".to_owned()),
                ("Reasoning", "1,200 tokens".to_owned())
            ]
        );
        assert_eq!(
            policy.definitions(),
            [
                ("Goal", "Off".to_owned()),
                ("Permissions", "Approve for me".to_owned()),
                ("Guardrails", "Always Ask".to_owned()),
                ("Answers", "Auto".to_owned()),
                ("Execution", "Full Access".to_owned()),
                ("Defer", "On".to_owned()),
            ]
        );
        assert_eq!(
            diagnostics(None, None),
            ("No measured model yet".into(), vec![])
        );
        assert!(reads::todos(&json!([{}])).is_err());
        assert!(reads::compactions(&json!({"data":[{"trigger":"auto"}]})).is_err());
        assert_eq!(
            reads::compactions(&json!({"data":[]})).unwrap(),
            Compactions::default()
        );
    }

    #[test]
    fn context_usage_section_names_the_summary_scope() {
        use serde_json::json;

        assert_eq!(
            reads::usage_label(&Ok(json!({"scope":"family"}))),
            "Family usage"
        );
        assert_eq!(
            reads::usage_label(&Ok(json!({"scope":"subtree"}))),
            "Subtree usage"
        );
        assert_eq!(
            reads::usage_label(&Ok(json!({"scope":"session"}))),
            "Session usage"
        );
        assert_eq!(reads::usage_label(&Ok(json!({}))), "Session usage");
        assert_eq!(
            reads::usage_label(&Err(crate::workspace::INVALID_DATA)),
            "Session usage"
        );
    }

    #[test]
    fn cache_accounting_scope_keeps_partial_tokens_and_independent_reported_zeroes() {
        use serde_json::json;

        for scope in ["session", "family", "subtree"] {
            let mut summary = json!({"scope":scope,"logical":3,
                "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}},
                "cacheReadReported":true,"cacheWriteReported":false});
            let rows = Section::usage(Ok(summary.clone())).pairs().unwrap();
            assert!(
                rows.contains(&("Reported tokens".into(), "at least 106".into())),
                "{scope}: {rows:?}"
            );
            let figures = crate::usage::scope_usage(&summary);
            assert!(figures.contains(&("Cache read", "25".into())));
            assert!(figures.contains(&("Cache write", "≥8".into())));
            summary["tokens"] =
                json!({"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}});
            summary["cacheReadReported"] = json!(false);
            summary["cacheWriteReported"] = json!(true);
            let figures = crate::usage::scope_usage(&summary);
            assert!(
                figures.contains(&("Cache write", "0".into())),
                "{scope}: {figures:?}"
            );
            assert!(!figures.contains(&("Cache read", "0".into())));
        }
    }

    #[test]
    fn cache_accounting_latest_response_uses_input_not_context_and_rejects_impossible_reads() {
        use serde_json::json;

        let mut message = json!({"type":"assistant","model":{"providerID":"synthetic","id":"a"},
            "tokens":{"input":60,"output":200,"reasoning":100,"cache":{"read":25,"write":15}},
            "diagnostics":{"contextLimit":500,"contextUsed":400,
                "providerCache":{"readReported":true,"writeReported":true}}});
        for (used, limit, reported, hit) in [
            (400, 500, true, Some(250)),
            (25, 25, true, Some(250)),
            (24, 500, false, None),
            (400, 24, false, None),
        ] {
            message["metadata"]["ycoding.contextUsed"] = json!(used);
            message["diagnostics"]["contextLimit"] = json!(limit);
            let items = std::slice::from_ref(&message);
            let cache = step_cache(items).unwrap();
            assert_eq!(context_report(items).unwrap().unwrap().used, used);
            assert_eq!(
                (cache.read_reported, cache.hit_tenths),
                (reported, hit),
                "used={used}, limit={limit}"
            );
            assert!(cache.write_reported);
            assert_eq!(cache.cache_write, 15);
        }
    }

    #[test]
    fn latest_response_without_tokens_does_not_inherit_earlier_cache() {
        use serde_json::json;

        let messages = [
            json!({"type":"assistant","tokens":{
                "input":10,"output":2,"reasoning":1,"cache":{"read":30,"write":0}
            }}),
            json!({"type":"assistant"}),
        ];
        assert!(step_cache(&messages[..1]).is_some());
        assert_eq!(step_cache(&messages), None);
    }

    #[test]
    fn latest_response_cache_accepts_integer_valued_wire_doubles() {
        let messages = [serde_json::json!({
            "type":"assistant",
            "tokens":{"input":8000.0,"output":620.0,"reasoning":120.0,
                "cache":{"read":24000.0,"write":0.0}},
            "diagnostics":{"providerCache":{"readReported":true,"writeReported":true}}
        })];
        let cache = step_cache(&messages).unwrap();
        assert_eq!(cache.hit_tenths, Some(750));
        assert_eq!(cache.uncached_input, 8000);
        assert_eq!(cache.output, 620);
        assert_eq!(cache.reasoning, 120);
        assert!(cache.write_reported);
    }

    #[test]
    fn step_cache_reports_only_the_latest_response_and_preserves_missing_ratios() {
        use serde_json::{Value, json};

        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/context-window-journey.json"
        ))
        .unwrap();
        let mut items = fixture["transcript"].as_array().unwrap().clone();
        assert_eq!(
            step_cache(&items),
            Some(StepCache {
                uncached_input: 4000,
                output: 600,
                reasoning: 200,
                cache_read: 8000,
                cache_write: 0,
                read_reported: true,
                write_reported: false,
                hit_tenths: Some(667),
            })
        );
        items.push(json!({"type": "compaction"}));
        assert!(context_report(&items).unwrap().unwrap().stale.is_some());
        assert_eq!(step_cache(&items).unwrap().hit_tenths, Some(667));

        items.push(json!({"type":"assistant","tokens":{
            "input":10,"output":200,"reasoning":100,"cache":{"read":0,"write":5}
        }}));
        let latest = items.last_mut().unwrap();
        assert_eq!(
            step_cache(std::slice::from_ref(latest)).unwrap().hit_tenths,
            None
        );
        latest["diagnostics"] = json!({"providerCache":{"readReported":true}});
        assert_eq!(
            step_cache(std::slice::from_ref(latest)).unwrap().hit_tenths,
            Some(0)
        );
        latest["tokens"]["cache"]["read"] = json!(7);
        latest["diagnostics"]["providerCache"]["readReported"] = json!(false);
        assert_eq!(step_cache(&items).unwrap().cache_read, 7);
        assert!(!step_cache(&items).unwrap().read_reported);
        assert_eq!(step_cache(&items).unwrap().hit_tenths, None);
        assert!(step_cache(&[]).is_none());
    }

    #[test]
    fn retained_context_preserves_wire_roles_order_and_bounded_summaries() {
        let mut fixture: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/context-retained-transcript.json"
        ))
        .unwrap();
        fixture.push(serde_json::json!({
            "id": "unicode",
            "type": "user",
            "text": format!("{}🧪 rest", "a".repeat(159)),
        }));
        let projected = retained_messages(&fixture);
        let expected = [
            ("one", "user", "hello"),
            ("two", "user", "later"),
            ("system", "system", "system reminder"),
            ("synthetic", "synthetic", "synthetic selection"),
            ("shell", "shell", "pwd"),
            ("assistant", "assistant", "assistant"),
            ("compact", "compaction", "compaction"),
        ];
        assert_eq!(
            projected[..expected.len()]
                .iter()
                .map(|item| (item.id.as_str(), item.role.as_str(), item.summary.as_str()))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            projected[expected.len()].summary,
            format!("{}�", "a".repeat(159))
        );
        assert!(retained_messages(&[]).is_empty());
    }

    #[test]
    fn guardrail_history_keeps_unrecorded_fields_and_termination_reasons() {
        use serde_json::{Value, json};

        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/context-guardrail-journey.json"
        ))
        .unwrap();
        let history = GuardrailHistory::reported(&fixture);
        assert_eq!(history.root.as_deref(), Some("ses_test"));
        let decisions = history.decisions.unwrap();
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].outcome, "Allowed once");
        assert_eq!(decisions[0].rules, ["synthetic.exec"]);
        assert_eq!(decisions[0].request.as_deref(), Some("grq_history"));
        assert_eq!(decisions[0].source_message.as_deref(), Some("msg_response"));
        assert_eq!(decisions[0].tool_call.as_deref(), Some("call_read"));
        assert_eq!(decisions[0].confidence, None);
        assert_eq!(decisions[1].outcome, "Rejected");
        assert_eq!(decisions[1].confidence, Some(0.9));
        assert_eq!(decisions[1].source_message, None);
        assert_eq!(GuardrailHistory::reported(&json!({})).decisions, None);
        assert_eq!(
            GuardrailHistory::reported(&json!({"decisions":[]})).decisions,
            Some(Vec::new())
        );
        let history = GuardrailHistory::reported(&json!({"decisions":[
            {"reason":"expired","reply":"reject"},
            {"reason":"cancelled","reply":"once"},
            {}
        ]}));
        let rows = history.decisions.unwrap();
        assert_eq!(rows[0].outcome, "Expired · did not run");
        assert_eq!(rows[1].outcome, "Cancelled · did not run");
        assert_eq!(rows[2].outcome, "Decision unrecorded");
    }

    #[test]
    fn a_decision_card_is_headed_by_its_recorded_rules_and_scoped_by_its_session() {
        let history = GuardrailHistory::reported(&serde_json::json!({
            "rootSessionID": "ses_root",
            "profile": "standard",
            "customRules": 0,
            "approvals": 0,
            "blocked": 0,
            "counters": [],
            "invalidFiles": [],
            "decisions": [
                {"sessionID": "ses_child", "created": 7, "requestID": "grq_model", "reply": "always",
                 "decidedBy": "decision-model", "choice": "approve_all", "confidence": 0.9,
                 "ruleIDs": ["standard.review.fixture", "custom.second"]},
                {"created": 6, "requestID": "grq_plain", "reply": "once", "decidedBy": "manual"}
            ]
        }));
        let rows = history.decisions.unwrap();
        assert_eq!(
            (rows[0].heading(), rows[0].scope_line()),
            (
                "standard.review.fixture, custom.second".to_owned(),
                Some("scope ses_child".to_owned())
            )
        );
        assert_eq!(
            (rows[1].heading(), rows[1].scope_line()),
            ("Rule unrecorded".to_owned(), None)
        );
    }

    #[test]
    fn guardrail_history_decided_by_labels_fallback_closed_and_filters() {
        use serde_json::json;

        let history = GuardrailHistory::reported(&json!({
            "rootSessionID": "ses_root",
            "decisions": [
                {"requestID": "grq_manual", "reply": "once", "decidedBy": "manual"},
                {"requestID": "grq_model", "reply": "always", "decidedBy": "decision-model"},
                {"requestID": "grq_coord", "reply": "reject", "decidedBy": "coordinator"},
                {"requestID": "grq_legacy", "reply": "once", "actor": "coordinator"},
                {"requestID": "grq_missing", "reply": "once"},
                {"requestID": "grq_bogus", "reply": "once", "decidedBy": "robot"},
                {"requestID": "grq_expired_manual", "reason": "expired", "reply": "reject", "decidedBy": "manual"},
                {"requestID": "grq_cancelled_model", "reason": "cancelled", "reply": "once", "decidedBy": "decision-model"},
                {"requestID": "grq_cancelled_actor", "reason": "cancelled", "reply": "once", "actor": "coordinator"}
            ]
        }));
        let rows = history.decisions.unwrap();
        assert_eq!(rows.len(), 9);
        assert_eq!(rows[0].decided_by, Some(GuardrailDecisionMaker::Manual));
        assert_eq!(rows[0].decided_by_label(), "Manual");
        assert_eq!(
            rows[1].decided_by,
            Some(GuardrailDecisionMaker::DecisionModel)
        );
        assert_eq!(rows[1].decided_by_label(), "Automatic · decision model");
        assert_eq!(
            rows[2].decided_by,
            Some(GuardrailDecisionMaker::Coordinator)
        );
        assert_eq!(rows[2].decided_by_label(), "Coordinator");
        assert_eq!(
            rows[3].decided_by,
            Some(GuardrailDecisionMaker::Coordinator)
        );
        assert_eq!(rows[3].decided_by_label(), "Coordinator");
        assert_eq!(rows[4].decided_by, None);
        assert_eq!(rows[4].decided_by_label(), "Decision maker unrecorded");
        assert_eq!(rows[5].decided_by, None);
        assert_eq!(rows[5].decided_by_label(), "Decision maker unrecorded");
        assert_eq!(rows[6].decided_by, None);
        assert_eq!(rows[6].outcome, "Expired · did not run");
        assert_eq!(rows[7].decided_by, None);
        assert_eq!(rows[7].outcome, "Cancelled · did not run");
        assert_eq!(rows[8].decided_by, None);
        assert_eq!(rows[8].outcome, "Cancelled · did not run");

        let count =
            |filter: GuardrailDecisionFilter| rows.iter().filter(|row| filter.matches(row)).count();
        assert_eq!(count(GuardrailDecisionFilter::All), 9);
        assert_eq!(count(GuardrailDecisionFilter::Manual), 1);
        assert_eq!(count(GuardrailDecisionFilter::DecisionModel), 1);
        assert_eq!(count(GuardrailDecisionFilter::Coordinator), 2);
        assert_eq!(count(GuardrailDecisionFilter::Unknown), 5);
    }

    #[test]
    fn guardrail_live_events_refresh_open_context_only_for_owned_family() {
        use serde_json::json;

        let mut data = Snapshot::new(Owner {
            revision: 1,
            generation: 1,
            session: "ses_one".into(),
        });
        let event = |kind: &str, session: &str, root: &str| {
            json!({
                "type": kind,
                "data": {
                    "sessionID": session,
                    "rootSessionID": root,
                    "requestID": "grq_live"
                }
            })
        };
        assert!(!data.observe_guardrail(Some(&event("guardrail.replied", "ses_one", "ses_one"))));

        data.context = Read::Ready(Context {
            completes_goal: true,
            policy: Err(String::new()),
            defaults: Err(String::new()),
            guardrails: Ok(GuardrailHistory {
                root: Some("ses_root".into()),
                decisions: Some(Vec::new()),
            }),
            tasks: Ok(Vec::new()),
            compactions: Ok(Compactions::default()),
        });
        assert!(data.observe_guardrail(Some(&event("guardrail.replied", "ses_one", "ses_one"))));
        assert!(data.observe_guardrail(Some(&event(
            "session.guardrail.decided.1",
            "ses_child",
            "ses_root"
        ))));
        assert!(data.observe_guardrail(Some(&event(
            "guardrail.cancelled",
            "ses_child",
            "ses_one"
        ))));
        assert!(data.observe_guardrail(Some(&event("guardrail.expired", "ses_one", "ses_other"))));
        assert!(!data.observe_guardrail(Some(&event(
            "guardrail.replied",
            "ses_other",
            "ses_other"
        ))));
        assert!(!data.observe_guardrail(Some(&event("permission.replied", "ses_one", "ses_one"))));
    }

    #[test]
    fn context_report_retry_requires_the_failed_current_session() {
        use crate::ui;

        let mut state = State {
            page: Page::Chat,
            connection: ui::Connection {
                generation: 4,
                phase: ui::ConnectionPhase::Ready {
                    revision: 7,
                    version: "test".into(),
                    pid: 1,
                },
                ..Default::default()
            },
            chat: ui::Chat {
                session: Some(ui::SessionRow {
                    id: "session".into(),
                    title: "Session".into(),
                    directory: None,
                    parent_id: None,
                    origin: None,
                    activity: 0,
                    archived: false,
                    removed: false,
                    pinned: false,
                    ordinary: true,
                    status_known: true,
                    running: false,
                    waiting: false,
                }),
                context: Read::Failed("Context could not be read".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let owner = Owner::current(&state).expect("connected Session");
        assert!(owner.can_retry_context_report(&state));
        let mut data = Snapshot::new(owner.clone());
        data.context = Read::Ready(Context {
            completes_goal: true,
            policy: Ok(SessionPolicy {
                configured_modes: None,
                goal: Some(("Keep this goal".into(), "active".into())),
                goal_accepted: None,
                goal_request: None,
                revision: None,
                permissions: "manual".into(),
                guardrails: "manual".into(),
                answers: "manual".into(),
                deferred: false,
                execution: ui::ExecutionMode::Sandboxed,
            }),
            defaults: Err("not reported".into()),
            guardrails: Err("not reported".into()),
            tasks: Ok(Vec::new()),
            compactions: Ok(Compactions::default()),
        });
        state.companion = Some(data);
        assert!(matches!(
            policy_intent(&state, &owner, ui::SessionManage::SetDeferral { expected: false }),
            Some(ui::Intent::ManageSession { revision: 7, session_id, change: ui::SessionManage::SetDeferral { expected: false } })
                if session_id == "session"
        ));
        assert!(
            policy_intent(
                &state,
                &owner,
                ui::SessionManage::SetDeferral { expected: true }
            )
            .is_none()
        );
        let stop = |text: &str, status: &str| ui::SessionManage::StopGoal {
            text: text.into(),
            status: status.into(),
        };
        assert!(policy_intent(&state, &owner, stop("Keep this goal", "active")).is_some());
        assert!(policy_intent(&state, &owner, stop("Changed goal", "active")).is_none());
        assert!(policy_intent(&state, &owner, stop("Keep this goal", "stopped")).is_none());
        let previous = Owner {
            session: "previous".into(),
            ..owner.clone()
        };
        assert!(!previous.can_retry_context_report(&state));
        state.connection.generation += 1;
        assert!(!owner.can_retry_context_report(&state));
        assert!(
            policy_intent(
                &state,
                &owner,
                ui::SessionManage::SetDeferral { expected: false }
            )
            .is_none()
        );
        let owner = Owner::current(&state).expect("reconnected Session");
        for report in [
            Read::Loading,
            Read::Ready(ui::AtRevision {
                revision: owner.revision,
                value: None,
            }),
            Read::Unavailable,
        ] {
            state.chat.context = report;
            assert!(!owner.can_retry_context_report(&state));
        }
    }

    #[test]
    fn toggles_persist_the_launch_choice_and_the_ring_targets_context() {
        let mut companion = Companion::default();
        assert_eq!(companion.toggle(), PresentationChange::Companion(true));
        assert!(companion.open);
        assert_eq!(companion.toggle_label(), "Close Session companion");
        assert_eq!(companion.context(), PresentationChange::Companion(false));
        assert!(!companion.open);
        assert_eq!(
            companion.show(Tab::Changes),
            PresentationChange::Companion(true)
        );
        assert_eq!(companion.tab, Tab::Changes);
        assert_eq!(companion.context(), PresentationChange::Companion(true));
        assert_eq!(companion.tab, Tab::Context);
        assert_eq!(companion.context(), PresentationChange::Companion(false));
        let launched = Presentation {
            companion: CompanionLaunch::Auto,
            ..Presentation::default()
        };
        assert!(Companion::startup(&launched, 1440.0).open);
        assert!(Companion::startup(&launched, 780.0).open);
        assert!(!Companion::startup(&launched, 779.0).open);
        assert!(Companion::docked(780.0));
        assert!(!Companion::docked(779.0));
    }

    #[test]
    fn running_tab_appears_only_while_running() {
        assert_eq!(
            Tab::tabs(false),
            vec![Tab::Activity, Tab::Review, Tab::Changes, Tab::Context]
        );
        assert_eq!(Tab::tabs(true).len(), 5);
        let mut companion = Companion::default();
        assert!(!companion.select(Tab::Running, false));
        assert!(companion.select(Tab::Running, true));
        assert_eq!(companion.visible_tab(false), Tab::Activity);
        assert_eq!(
            Tab::Changes.new_chat_text(),
            "No Session changes are available yet."
        );
        assert_eq!(
            Tab::Context.new_chat_text(),
            "Context is not reported until a response is available."
        );
    }

    #[test]
    fn context_labels_compact_counts() {
        assert_eq!(context_label(10, 0), "Unknown");
        assert_eq!(context_label(950, 1_000), "950 · 95%");
        assert_eq!(context_label(12_345, 200_000), "12.3K · 6%");
        assert_eq!(context_label(2_000_000, 4_000_000), "2M · 50%");
    }

    #[test]
    fn context_meter_uses_raw_thresholds_and_clamps_only_the_drawing() {
        use ContextLevel::*;
        assert_eq!(context_meter(10, 0), None);
        assert_eq!(context_meter(0, 100), Some((0., 0, Normal)));
        assert_eq!(context_meter(699, 1000), Some((0.699, 70, Normal)));
        assert_eq!(context_meter(70, 100), Some((0.7, 70, Warning)));
        assert_eq!(context_meter(899, 1000), Some((0.899, 90, Warning)));
        assert_eq!(context_meter(90, 100), Some((0.9, 90, Danger)));
        assert_eq!(context_meter(125, 100), Some((1., 125, Danger)));
    }

    #[test]
    fn context_window_journey_keeps_reported_and_estimated_counts_separate() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/context-window-journey.json"
        ))
        .unwrap();
        let mut transcript = fixture["transcript"].as_array().unwrap().clone();
        let report = context_report(&transcript).unwrap().unwrap();
        assert!(report.estimated_window);
        assert_eq!(Some(report.used), fixture["reported"].as_u64());
        assert_eq!(Some(report.limit), fixture["limit"].as_u64());
        assert_eq!(
            report.estimated_tokens(),
            fixture["estimated"].as_u64().map(u128::from)
        );
        assert_eq!(
            report.breakdown,
            [
                ("System", 1000),
                ("Tools", 1000),
                ("User", 2000),
                ("Assistant", 600),
                ("Reasoning", 200),
                ("Tool calls", 0),
                ("Other", 0),
            ]
        );
        let (fraction, percentage, _) = context_meter(report.used, report.limit).unwrap();
        assert_eq!((fraction, percentage), (0.064, 6));
        transcript.push(serde_json::json!({"type": "compaction"}));
        let stale = context_report(&transcript).unwrap().unwrap();
        assert_eq!(stale.estimated_tokens(), None);
        let mut empty = report;
        empty.breakdown.iter_mut().for_each(|(_, count)| *count = 0);
        assert_eq!(empty.estimated_tokens(), None);
    }

    #[test]
    fn context_usage_keeps_the_window_during_a_step_until_it_settles() {
        use serde_json::json;
        let model = json!({"providerID":"fixture","id":"editor"});
        let mut messages = vec![
            json!({"type":"assistant","model":model,"time":{"created":1,"completed":2},
                "diagnostics":{"contextUsed":490,"contextLimit":1000}}),
            json!({"type":"assistant","model":model,"time":{"created":3},
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}),
        ];
        let pending = context_report(&messages).unwrap().unwrap();
        assert_eq!(pending.used, 490);
        assert_eq!(pending.stale, None);
        assert_eq!(step_cache(&messages), None);
        messages[1]["time"]["completed"] = json!(4);
        let missing = context_report(&messages).unwrap().unwrap();
        assert_eq!(missing.used, 490);
        assert_eq!(
            missing.stale,
            Some("The latest response did not report context usage.")
        );
        messages[1]["diagnostics"] = json!({"contextUsed":510,"contextLimit":1000});
        let settled = context_report(&messages).unwrap().unwrap();
        assert_eq!((settled.used, settled.stale), (510, None));
    }

    #[test]
    fn context_usage_wire_doubles_keep_the_report_and_omit_empty_cache_placeholders() {
        use serde_json::json;
        let messages = [
            json!({"type":"assistant","model":{"providerID":"fixture","id":"editor"},
            "time":{"created":1,"completed":2},
            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
            "diagnostics":{"contextUsed":490.0,"contextLimit":1000.0}}),
        ];
        assert_eq!(context_report(&messages).unwrap().unwrap().used, 490);
        assert_eq!(step_cache(&messages), None);
    }

    #[test]
    fn context_later_response_without_window_does_not_label_old_estimates_as_current() {
        let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/context-window-journey.json"
        ))
        .unwrap();
        let messages = fixture["transcript"].as_array_mut().unwrap();
        messages.push(serde_json::json!({
            "type":"assistant", "model":{"id":"synthetic", "providerID":"synthetic"}
        }));
        let report = context_report(messages).unwrap().unwrap();
        assert!(report.stale.is_some());
        assert_eq!(report.estimated_tokens(), None);
    }

    #[test]
    fn a_response_without_a_context_limit_from_another_model_drops_the_old_window() {
        use serde_json::json;

        let answer = |model: &str, diagnostics: serde_json::Value| {
            json!({
                "type": "assistant",
                "model": {"id": model, "providerID": "llama"},
                "time": {"completed": 1},
                "tokens": {"input": 900, "output": 100, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                "diagnostics": diagnostics
            })
        };
        let mut items = vec![answer("sized", json!({"contextLimit": 100_000}))];
        assert!(context_report(&items).unwrap().is_some());
        items.push(answer("unlisted", json!({})));
        assert!(context_report(&items).unwrap().is_none());
    }

    #[test]
    fn context_report_prefers_ycoding_context_used_and_ignores_non_completed_compaction() {
        use serde_json::json;

        let mut items = vec![json!({
            "type": "assistant",
            "model": {"id": "claude-opus-5", "providerID": "anthropic", "variant":"high"},
            "tokens": {
                "input": 100_000,
                "output": 40_000,
                "reasoning": 10_000,
                "cache": {"read": 700_000, "write": 50_000}
            },
            "metadata": {"ycoding.contextUsed": 450_000.0},
            "diagnostics": {"contextLimit": 500_000}
        })];
        let report = context_report(&items).unwrap().unwrap();
        assert_eq!(report.variant.as_deref(), Some("high"));
        assert_eq!(report.used, 450_000);
        assert!(!report.estimated_window);
        assert_eq!(report.limit, 500_000);
        assert_eq!(report.stale, None);

        items.push(json!({"type": "compaction", "status": "failed"}));
        let after_failed = context_report(&items).unwrap().unwrap();
        assert_eq!(after_failed.used, 450_000);
        assert_eq!(after_failed.stale, None);

        items.push(json!({"type": "compaction", "status": "running"}));
        let after_running = context_report(&items).unwrap().unwrap();
        assert_eq!(after_running.stale, None);

        items.push(json!({"type": "compaction", "status": "completed"}));
        let after_completed = context_report(&items).unwrap().unwrap();
        assert!(after_completed.stale.is_some());
    }

    #[test]
    fn context_on_open_reads_the_screenshot_window_categories_and_history() {
        use serde_json::json;
        let model = json!({"providerID":"fixture","id":"editor"});
        let breakdown = json!({"system":12_000,"tools":48_000,"user":95_000,"assistant":120_000,
            "reasoning":60_000,"toolCalls":70_000,"other":6_812});
        let mut items = vec![
            json!({"type":"assistant","model":model,"time":{"created":1_000,"completed":2_000},
                "diagnostics":{"contextUsed":180_000,"contextLimit":500_000}}),
            json!({"type":"assistant","model":model,"time":{"created":3_000,"completed":4_000},
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}),
            json!({"type":"compaction"}),
            json!({"type":"assistant","model":model,"time":{"created":5_000,"completed":6_000},
                "diagnostics":{"contextUsed":276_408,"contextLimit":500_000,"contextBreakdown":breakdown}}),
        ];
        let report = context_report(&items).unwrap().unwrap();
        assert_eq!(
            report.window_lines(),
            [
                "276,408 of 500,000 tokens used".to_owned(),
                "223,592 remaining".to_owned(),
                "55% used".to_owned()
            ]
        );
        assert_eq!(
            report.estimated_line().as_deref(),
            Some("411,812 estimated input tokens")
        );
        assert_ne!(report.estimated_tokens(), Some(u128::from(report.used)));
        assert_eq!(
            report
                .categories()
                .into_iter()
                .map(|row| (row.label, row.tokens, row.share))
                .collect::<Vec<_>>(),
            [
                ("System", "12,000", "2.9%"),
                ("Tools", "48,000", "11.7%"),
                ("User", "95,000", "23.1%"),
                ("Assistant", "120,000", "29.1%"),
                ("Reasoning", "60,000", "14.6%"),
                ("Tool calls", "70,000", "17.0%"),
                ("Other", "6,812", "1.7%"),
            ]
            .map(|(label, tokens, share)| (label, tokens.to_owned(), share.to_owned()))
        );
        let history = &report.history;
        assert_eq!(history.len(), 3, "one point per completed step");
        assert_eq!(history[0].used, Some(180_000));
        assert_eq!(history[1].used, None, "a missing measurement stays a gap");
        assert_eq!(history[2].used, Some(276_408));
        assert_eq!(history[2].marker, Some("Compaction"));
        assert_eq!(
            history[2].detail(),
            format!(
                "Step 3 · 276,408 of 500,000 tokens · {} · Compaction",
                crate::usage::utc_timestamp(6_000)
            )
        );
        assert_eq!(history[1].detail(), "Step 2 · No measurement");
        assert_eq!(report.history_caption(), None);

        items.push(
            json!({"type":"assistant","model":{"providerID":"fixture","id":"other"},
            "time":{"created":7_000,"completed":8_000},
            "diagnostics":{"contextUsed":100_000,"contextLimit":400_000}}),
        );
        let changed = context_report(&items).unwrap().unwrap();
        assert_eq!(
            changed.history.last().unwrap().marker,
            Some("Model changed")
        );

        let single = context_report(&items[..1]).unwrap().unwrap();
        assert_eq!(
            single.history_caption(),
            Some(format!(
                "One measurement at {}",
                crate::usage::utc_timestamp(2_000)
            ))
        );
        assert_eq!(
            ContextReport::empty_history_caption(),
            "No context measurements yet."
        );
    }

    #[test]
    fn context_scopes_render_labeled_values_and_name_child_cost_failures() {
        use serde_json::json;
        let family = Section::usage(Ok(json!({
            "scope":"family","logical":4022,"usageReportedRequests":4022,
            "tokens":{"input":10,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
            "cost":167.6525095,"costCoverage":{"pricedRequests":927,"unpricedRequests":3095},
            "observedGenerationDurationNs":5
        })));
        assert_eq!(family.label, "Family usage");
        let rows = family.pairs().expect("labeled values");
        assert!(rows.contains(&("Recorded cost".to_owned(), "$167.65 recorded".to_owned())));
        assert!(rows.contains(&(
            "Pricing".to_owned(),
            "927 of 4,022 requests priced".to_owned()
        )));
        assert!(
            rows.iter().all(|(label, _)| !label.contains("costCoverage")
                && !label.contains("observedGenerationDurationNs")),
            "{rows:?}"
        );
        assert_eq!(
            child_cost_failure(3, "the runtime refused the request"),
            "Could not load costs for 3 child tasks: the runtime refused the request"
        );
    }

    #[test]
    fn policy_intent_allows_execution_and_autonomy_controls_while_session_action_is_uncertain() {
        let mut state = State {
            page: ui::Page::Chat,
            ..State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_cooking".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_cooking".into(),
            title: "Cooking".into(),
            directory: Some("/work".into()),
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        });
        let owner = Owner::current(&state).expect("connected Session");
        let mut data = Snapshot::new(owner.clone());
        data.context = Read::Ready(Context {
            completes_goal: true,
            policy: Ok(SessionPolicy {
                configured_modes: Some(ui::AutonomyModes([ui::Autonomy::Manual; 3])),
                goal: None,
                goal_accepted: None,
                goal_request: None,
                revision: Some(2),
                permissions: "manual".into(),
                guardrails: "manual".into(),
                answers: "manual".into(),
                deferred: false,
                execution: ui::ExecutionMode::Sandboxed,
            }),
            defaults: Err("not reported".into()),
            guardrails: Err("not reported".into()),
            tasks: Ok(Vec::new()),
            compactions: Ok(Compactions::default()),
        });
        state.companion = Some(data);
        state.session_action.uncertain = Some("ses_cooking".into());

        assert!(
            policy_intent(
                &state,
                &owner,
                ui::SessionManage::SetExecution {
                    expected: Some(ui::ExecutionMode::Sandboxed),
                    execution: ui::ExecutionMode::FullAccess,
                },
            )
            .is_some()
        );
        assert!(
            policy_intent(
                &state,
                &owner,
                ui::SessionManage::ApplyAutonomy {
                    previous: ui::AutonomyModes([ui::Autonomy::Manual; 3]),
                    modes: ui::AutonomyModes([ui::Autonomy::Auto; 3]),
                },
            )
            .is_some()
        );
        assert!(
            policy_intent(
                &state,
                &owner,
                ui::SessionManage::SetDeferral { expected: false },
            )
            .is_none()
        );
    }
}
