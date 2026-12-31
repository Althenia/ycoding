use super::*;
mod activity;
mod usage_dock;
use crate::companion::patch::{self, Cell, Kind, Row};
use crate::{
    companion::{
        Account, Companion, Owner, Query, Request, Section, SessionNavigation, SessionPolicy,
        Snapshot, Tab,
    },
    ui::DisplayValue,
};

pub(super) const GOAL_FIELD: &str = "companion-policy-goal-draft";
const POLICY_TITLE: &str = "Session policy";

#[derive(Clone, Copy)]
struct PatchDisplay {
    view: presentation::DiffView,
    wrap: bool,
    available: f32,
    palette: presentation::ShellPalette,
}

#[derive(Clone)]
pub(super) enum Action {
    Toggle,
    Close,
    Context,
    Show(Tab),
    InspectGoal,
    GoalReady(Owner, String),
    Tab(Tab),
    TabMenu,
    Refresh,
    RetryContextReport(Owner),
    Read(Query),
    Review(RequestKey),
    SubmitReviewText(RequestKey),
    SideChats(Owner),
    FollowActivity(Owner, String),
    ChildDetails(String),
    InspectShell(Owner, String, String),
    Shell(Option<String>),
    File(Option<String>),
    Turn(Option<String>),
    Navigate(Owner, SessionNavigation),
    FullChanges,
    Disclosure(&'static str),
    GuardrailDetails(HistoryKey),
    GuardrailFilter(crate::companion::GuardrailDecisionFilter),
    ChangePolicy(Owner, ui::SessionManage),
    ResetGoalDraft,
    StageAutonomy(Owner, usize, ui::Autonomy),
    ResetAutonomyDraft,
    SaveAutonomyDefault(Owner, ui::AutonomyCategory, bool),
    SelectContextSource(Option<String>),
    ToggleContextCategory(&'static str),
    SelectContextTurn(Option<usize>),
    OpenContextScreen(usize),
    OpenUsageScreen(usize),
    UsageDock(usage_dock::DockAction),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HistoryKey {
    session: Option<String>,
    request: Option<String>,
    created: Option<u64>,
    unrecorded_index: Option<usize>,
}

fn review_waiting(created: Option<u64>, now: u64) -> String {
    created
        .and_then(|start| now.checked_sub(start))
        .map_or_else(
            || "Waiting".into(),
            |age| format!("Waiting · {}", crate::team::duration(age)),
        )
}

fn waiting_title(item: &ui::PendingRequest) -> (String, bool) {
    use ui::{RequestKind, ReviewKind};
    let asked = match &item.kind {
        RequestKind::Form(fields) | RequestKind::Review(ReviewKind::Form(fields))
            if item.is_question_form() =>
        {
            fields
                .first()
                .and_then(|field| field.description.as_deref())
        }
        RequestKind::Question(questions) | RequestKind::Review(ReviewKind::Question(questions)) => {
            questions.first().map(|question| question.title.as_str())
        }
        _ => None,
    };
    let line = asked
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if line.is_empty() {
        (view::safe_text(&item.title), false)
    } else {
        (view::safe_text(&line), true)
    }
}

#[derive(Default)]
pub(super) struct PendingOpen {
    awaiting_chat: bool,
    action: Option<Action>,
}

const CONTEXT_SOURCE: &str = "Source";

impl PendingOpen {
    pub(super) fn begin_page_intent(&mut self, target: Page, current: Page) {
        self.awaiting_chat = target == Page::Chat && current != Page::Chat;
        self.action = None;
    }

    pub(super) fn clear(&mut self) {
        self.awaiting_chat = false;
        self.action = None;
    }

    pub(super) fn defer_if_awaiting(&mut self, action: Action) -> bool {
        if self.awaiting_chat && is_deferred_open(&action) {
            self.action = Some(action);
            return true;
        }
        false
    }

    pub(super) fn take_on_chat(&mut self) -> Option<Action> {
        self.awaiting_chat = false;
        self.action.take()
    }

    #[cfg(test)]
    pub(super) fn action(&self) -> Option<&Action> {
        self.action.as_ref()
    }

    #[cfg(test)]
    pub(super) fn is_awaiting_chat(&self) -> bool {
        self.awaiting_chat
    }
}

fn empty_state(text: &'static str) -> gpui::Stateful<gpui::Div> {
    gpui::div()
        .id("companion-empty-state")
        .role(gpui::Role::Status)
        .aria_label(text)
        .child(text)
}

fn is_deferred_open(action: &Action) -> bool {
    matches!(
        action,
        Action::Show(_) | Action::OpenContextScreen(_) | Action::OpenUsageScreen(_)
    )
}

pub(super) struct Panel {
    pub state: Companion,
    pub docked: bool,
    pub(super) reading: bool,
    pub focus: FocusHandle,
    toggle: FocusHandle,
    full_toggle: FocusHandle,
    patch_scroll: ScrollHandle,
    patch_layout: Option<(f32, presentation::DiffPreferences)>,
    opener: Option<FocusHandle>,
    pub(super) owner: Option<Owner>,
    running_children: bool,
    running_requested: bool,
    children: Vec<String>,
    shell: Option<String>,
    pub(super) path: Option<String>,
    pub(super) turn: Option<String>,
    pub(super) expanded_child: Option<String>,
    pub(super) selected_source: Option<String>,
    child_reread_owed: bool,
    pending_child: bool,
    pending_compaction: bool,
    selected_job: Option<String>,
    pub(super) expanded_category: Option<&'static str>,
    pub(super) selected_turn: Option<usize>,
    full: bool,
    pub(super) page: Option<Tab>,
    tab_menu: bool,
    pub(super) expanded: Vec<&'static str>,
    guardrail_details: Vec<HistoryKey>,
    guardrail_filter: crate::companion::GuardrailDecisionFilter,
    goal_baseline: Option<(String, String)>,
    goal_revision: Option<u64>,
    pub(super) pending_goal: Option<(Owner, String)>,
    context_scroll: ScrollHandle,
    pub(super) usage_dock: Option<usage_dock::State>,
    usage_dock_synced: bool,
    usage_ranges: usage_dock::Chosen,
    autonomy_draft: Option<(ui::AutonomyModes, ui::AutonomyModes)>,
    pub(super) pending_open: PendingOpen,
    pub preview: Option<(crate::interaction::Owner, crate::interaction::Generation)>,
}

impl Panel {
    pub(super) fn new(
        presentation: &presentation::Presentation,
        window: &Window,
        cx: &App,
    ) -> Self {
        let width = f64::from(window.viewport_size().width);
        Self {
            state: Companion::startup(presentation, width),
            docked: Companion::docked(width),
            reading: false,
            focus: cx.focus_handle(),
            toggle: cx.focus_handle(),
            full_toggle: cx.focus_handle().tab_stop(true),
            patch_scroll: ScrollHandle::new(),
            patch_layout: None,
            opener: None,
            owner: None,
            running_children: false,
            running_requested: false,
            children: Vec::new(),
            shell: None,
            path: None,
            turn: None,
            expanded_child: None,
            selected_source: None,
            child_reread_owed: false,
            pending_child: false,
            pending_compaction: false,
            selected_job: None,
            expanded_category: None,
            selected_turn: None,
            full: false,
            page: None,
            tab_menu: false,
            expanded: Vec::new(),
            guardrail_details: Vec::new(),
            guardrail_filter: crate::companion::GuardrailDecisionFilter::All,
            goal_baseline: None,
            goal_revision: None,
            pending_goal: None,
            context_scroll: ScrollHandle::new(),
            usage_dock: None,
            usage_dock_synced: false,
            usage_ranges: usage_dock::Chosen::default(),
            autonomy_draft: None,
            pending_open: PendingOpen::default(),
            preview: None,
        }
    }

    fn focus_open(&mut self, window: &mut Window, cx: &mut App) {
        self.opener = window
            .focused(cx)
            .filter(|focus| !self.focus.contains_focused(window, cx) && focus != &self.focus);
        window.focus(&self.focus, cx);
    }

    fn focus_closed(&mut self, window: &mut Window, cx: &mut App) {
        let focus = self.opener.take().unwrap_or_else(|| self.toggle.clone());
        window.focus(&focus, cx);
    }
}

impl Desktop {
    fn companion_data(&self) -> Option<&Snapshot> {
        let session_id = self.state.chat.session.as_ref().map(|row| row.id.as_str());
        let preserving = matches!(
            self.state.connection.phase,
            ui::ConnectionPhase::Ready { .. } | ui::ConnectionPhase::Reconnecting
        );
        self.state.companion.as_ref().filter(|data| {
            self.companion.owner.as_ref() == Some(&data.owner)
                || (self.state.page == Page::Chat
                    && preserving
                    && session_id == Some(data.owner.session.as_str()))
        })
    }

    pub(super) fn inspector_open(&self) -> bool {
        self.companion.state.open || self.companion.reading
    }

    fn running_tab_available(&self) -> bool {
        if self.companion.running_requested
            || (self.screen_index.review_at == Some(13) && self.companion.state.tab == Tab::Running)
        {
            return true;
        }
        (self.companion.owner.is_some()
            || matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Reconnecting
            ))
            && (self.companion.running_children
                || self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|row| row.status_known && row.running))
    }

    pub(super) fn visible_companion_tab(&self) -> Tab {
        self.companion
            .state
            .visible_tab(self.running_tab_available())
    }

    pub(super) fn companion_full_changes(&self) -> bool {
        self.companion.usage_dock.is_none()
            && self.companion.state.open
            && self.visible_companion_tab() == Tab::Changes
            && self.companion.full
    }

    pub(super) fn companion_page(&self) -> bool {
        self.companion.usage_dock.is_none()
            && self.companion.state.open
            && self.companion.page == Some(self.visible_companion_tab())
    }

    fn close_usage_dock(&mut self) {
        if self.companion.usage_dock.take().is_some()
            || std::mem::take(&mut self.companion.usage_dock_synced)
            || self.state.usage_dock
        {
            self.write(Intent::UsageDock(false));
        }
    }

    fn reset_goal_draft(&mut self) {
        self.inputs.remove(GOAL_FIELD);
        self.companion.goal_baseline = None;
        self.companion.goal_revision = None;
    }

    pub(super) fn goal_command(
        &mut self,
        objective: String,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let Some(owner) = Owner::current(&self.state).filter(|owner| {
            self.opening_session.is_none()
                && self.state.chat.selected_session.as_ref() == Some(&owner.session)
        }) else {
            self.notice = Some(ui::NEEDS_SESSION.into());
            return;
        };
        if objective.is_empty() {
            self.handle_companion(Action::Show(Tab::Context), window, cx);
            for key in [CONTEXT_MORE, POLICY_TITLE] {
                if !self.companion.expanded.contains(&key) {
                    self.companion.expanded.push(key);
                }
            }
            self.companion.context_scroll.scroll_to_bottom();
            return;
        }
        if self.draft.has_images() || !self.draft.picks().is_empty() {
            self.notice = Some("Keep attachments in a message. A goal uses text only.".into());
            return;
        }
        if self.companion.pending_goal.is_some() || self.state.session_action.busy || self.dialog {
            return;
        }
        let context = self
            .state
            .companion
            .as_ref()
            .filter(|data| data.owner == owner)
            .map(|data| &data.context);
        let Some(Read::Ready(context)) = context else {
            if !matches!(context, Some(Read::Loading))
                && !self.write(Intent::ReadCompanion(Request {
                    owner: owner.clone(),
                    query: Query::Context,
                }))
            {
                return;
            }
            self.companion.pending_goal = Some((owner, objective));
            return;
        };
        let Ok(policy) = &context.policy else {
            self.notice =
                Some("Refresh Session policy before setting a goal. The draft was kept.".into());
            self.read_companion(Query::Context);
            return;
        };
        if policy.duplicate_goal(&objective) {
            self.notice = Some("This goal is already active or being prepared.".into());
            return;
        }
        let change = ui::SessionManage::SetGoal {
            text: objective.clone(),
            previous: policy.goal.clone(),
            policy_revision: policy.revision,
        };
        let Some(intent) = crate::companion::policy_intent(&self.state, &owner, change.clone())
        else {
            self.notice =
                Some("Refresh the Session before setting a goal. The draft was kept.".into());
            return;
        };
        let submit = move |root: &mut Desktop, _: &mut Window, _: &mut Context<Root>| {
            if root.opening_session.is_none()
                && !root.draft.has_images()
                && root.draft.picks().is_empty()
                && root.draft.goal().as_ref() == Some(&objective)
                && crate::companion::policy_intent(&root.state, &owner, change).as_ref()
                    == Some(&intent)
                && root.write(intent)
            {
                root.draft.await_command(&root.state);
            }
        };
        if policy.goal.is_some()
            || policy
                .goal_request
                .as_ref()
                .is_some_and(|(_, status, _)| matches!(status.as_str(), "accepted" | "generating"))
        {
            self.prompt(
                "Replace the Session goal?",
                "Use the objective in the composer instead of the current goal request.",
                &["Cancel", "Replace goal"],
                window,
                cx,
                submit,
            );
        } else {
            submit(self, window, cx);
        }
    }

    fn autonomy_default_intent(
        &self,
        owner: &Owner,
        category: ui::AutonomyCategory,
        reset: bool,
    ) -> Option<Intent> {
        if !self.inspector_open()
            || self.visible_companion_tab() != Tab::Context
            || !self.companion.expanded.contains(&POLICY_TITLE)
        {
            return None;
        }
        let Read::Ready(context) = &self.companion_data()?.context else {
            return None;
        };
        let mode = if reset {
            ui::Autonomy::Manual
        } else {
            category.mode(context.policy.as_ref().ok()?.configured_modes?)
        };
        let previous = category.mode(*context.defaults.as_ref().ok()?);
        crate::companion::policy_intent(
            &self.state,
            owner,
            ui::SessionManage::SaveAutonomyDefault {
                category,
                mode,
                previous,
            },
        )
    }

    fn policy_draft_matches(&self, change: &ui::SessionManage) -> bool {
        match change {
            ui::SessionManage::SetGoal {
                text,
                previous,
                policy_revision,
            } => {
                self.inputs.contains_key(GOAL_FIELD)
                    && self.companion.expanded.contains(&POLICY_TITLE)
                    && self.field_text(GOAL_FIELD).trim() == text
                    && &self.companion.goal_baseline == previous
                    && self.companion.goal_revision == *policy_revision
            }
            ui::SessionManage::ApplyAutonomy { previous, modes } => {
                self.companion.expanded.contains(&POLICY_TITLE)
                    && self.companion.autonomy_draft == Some((*previous, *modes))
            }
            _ => true,
        }
    }

    fn read_companion(&mut self, query: Query) {
        if (self.inspector_open()
            || (matches!(query, Query::Activity | Query::Context) && self.atelier_workspace()))
            && let Some(owner) = &self.companion.owner
        {
            if query == Query::Context && self.inspector_open() {
                self.companion.guardrail_details.clear();
            }
            self.write(Intent::ReadCompanion(Request {
                owner: owner.clone(),
                query,
            }));
        }
    }

    fn sync_context_turn(&mut self) {
        let report = match self.companion.selected_source.as_ref() {
            Some(id) => self
                .companion_data()
                .and_then(|data| match &data.child_context {
                    Some((child, Read::Ready(context))) if child == id => context.report.as_ref(),
                    _ => None,
                }),
            None => view::displayable(&self.state.chat.context, &self.state.connection)
                .and_then(Option::as_ref),
        };
        let Some(report) = report else { return };
        let selected = if let Some(job) = self.companion.selected_job.as_ref() {
            self.companion.selected_turn = report
                .history
                .iter()
                .position(|point| point.job_id.as_ref() == Some(job));
            return;
        } else if self.companion.pending_compaction {
            report
                .history
                .iter()
                .position(|point| point.is_compaction())
        } else {
            self.companion.selected_turn
        };
        let Some(index) = selected else { return };
        let job = report
            .history
            .get(index)
            .and_then(|point| point.job_id.clone());
        self.companion.pending_compaction = false;
        self.companion.selected_job = job;
        self.companion.selected_turn = Some(index);
    }

    fn sync_child_context(&mut self) {
        let Some(data) = self
            .companion_data()
            .filter(|data| self.companion.owner.as_ref() == Some(&data.owner))
        else {
            return;
        };
        let Read::Ready(activity) = &data.activity else {
            return;
        };
        let selected = if self.companion.pending_child {
            activity
                .children
                .first()
                .map(|child| child.session_id.clone())
        } else {
            self.companion.selected_source.clone().filter(|id| {
                activity
                    .children
                    .iter()
                    .any(|child| child.session_id == *id)
            })
        };
        let missing = selected.as_ref().is_some_and(|id| {
            data.child_context
                .as_ref()
                .is_none_or(|(current, _)| current != id)
        });
        let failed = data.child_context.as_ref().is_some_and(|(current, read)| {
            selected.as_ref() == Some(current) && matches!(read, Read::Failed(_))
        });
        let reread = reread_after_reconnect(
            &mut self.companion.child_reread_owed,
            matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Ready { .. }
            ),
            failed,
        );
        self.companion.pending_child = false;
        if self.companion.selected_source != selected {
            self.companion.expanded_category = None;
            self.companion.selected_job = None;
            self.companion.pending_compaction = false;
            self.companion.selected_turn = None;
            self.companion.selected_source.clone_from(&selected);
        }
        if (missing || reread)
            && let Some(id) = selected
        {
            self.read_companion(Query::ChildContext(id));
        }
    }

    fn read_companion_tab(&mut self, refresh: bool) {
        let tab = self.visible_companion_tab();
        if refresh
            && tab == Tab::Activity
            && let Some(id) = self.companion.shell.clone()
        {
            self.read_companion(Query::Shell { id, cursor: None });
        }
        for query in [
            Some(Query::Activity),
            (self.atelier_workspace() && tab != Tab::Context).then_some(Query::Context),
            match tab {
                Tab::Activity | Tab::Running => Some(Query::Bridges),
                Tab::Review => None,
                Tab::Changes => Some(Query::Changes),
                Tab::Context => Some(Query::Context),
            },
        ]
        .into_iter()
        .flatten()
        {
            let missing = self.companion_data().is_none_or(|data| match query {
                Query::Activity => data.activity == Read::Unavailable,
                Query::Bridges => data.bridges == Read::Unavailable,
                Query::Changes => data.changes == Read::Unavailable,
                Query::Context => data.context == Read::Unavailable,
                _ => false,
            });
            if refresh || missing {
                self.read_companion(query);
            }
        }
    }

    fn captured_files(&self) -> Option<&[crate::workspace::FileChange]> {
        if let Some(turn) = &self.companion.turn
            && let Some(Snapshot {
                changes: Read::Ready(changes),
                ..
            }) = self.companion_data()
            && let Some(entry) = changes.turns.iter().find(|entry| &entry.id == turn)
        {
            return Some(&entry.files);
        }
        view::displayable(&self.state.chat.files, &self.state.connection).map(Vec::as_slice)
    }

    fn selected_patch_index(&self, single: bool) -> Option<usize> {
        crate::companion::captured_patch_index(
            self.captured_files()?,
            self.companion.path.as_deref(),
            single,
        )
    }

    fn reveal_selected_patch(&self) {
        if let Some(index) = self.selected_patch_index(self.appearance.diff.single) {
            self.companion.patch_scroll.scroll_to_top_of_item(index);
        }
    }

    pub(super) fn sync_companion(&mut self, window: &mut Window, cx: &mut App) {
        if self.state.page != Page::Chat || self.companion.usage_dock.is_none() {
            self.companion.usage_dock_synced = false;
        } else if !self.companion.usage_dock_synced {
            self.companion.usage_dock_synced = true;
            self.write(Intent::UsageDock(true));
        }
        let docked = self.companion_docked(window);
        if self.companion.docked != docked {
            self.companion.docked = docked;
            self.hide_companion_preview();
        }
        let reading = self.atelier_view == crate::atelier::View::Focus
            && self.reading.right
            && self.atelier_workspace();
        let entering = reading && !self.companion.reading;
        self.companion.reading = reading;
        if !self.inspector_open() || self.companion.state.tab != Tab::Running {
            self.companion.running_requested = false;
        }
        self.park_hidden_review();
        if entering && !self.companion.state.open {
            self.companion.state.tab = Tab::Changes;
        }
        let owner = Owner::current(&self.state);
        if let Some((pending, objective)) = &self.companion.pending_goal {
            if owner.as_ref() != Some(pending) || self.draft.goal().as_ref() != Some(objective) {
                self.companion.pending_goal = None;
            } else if let Some(data) = self
                .state
                .companion
                .as_ref()
                .filter(|data| &data.owner == pending)
            {
                match &data.context {
                    Read::Ready(_) => {
                        let action = Action::GoalReady(pending.clone(), objective.clone());
                        self.companion.pending_goal = None;
                        let _ = self.sender.try_send(super::Action::Companion(action));
                    }
                    Read::Failed(error) => {
                        self.notice = Some(error.clone());
                        self.companion.pending_goal = None;
                    }
                    _ => {}
                }
            }
        }
        if self.companion.owner != owner {
            let same_session = match (&self.companion.owner, &owner) {
                (Some(prev), Some(next)) => prev.session == next.session,
                (Some(prev), None)
                    if matches!(
                        self.state.connection.phase,
                        ui::ConnectionPhase::Reconnecting
                    ) =>
                {
                    self.state.page == Page::Chat
                        && self
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|session| session.id == prev.session)
                }
                (None, Some(next)) => self
                    .state
                    .companion
                    .as_ref()
                    .is_some_and(|data| data.owner.session == next.session),
                _ => false,
            };
            self.hide_companion_preview();
            self.companion.owner = owner;
            self.reset_goal_draft();
            self.companion.autonomy_draft = None;
            if !same_session {
                if self.companion.focus.contains_focused(window, cx)
                    && self.state.page == Page::Chat
                {
                    window.focus(&self.companion.toggle, cx);
                }
                self.companion.running_children = false;
                self.companion.running_requested = false;
                self.companion.children.clear();
                self.companion.expanded_child = None;
                self.companion.selected_source = None;
                self.companion.pending_child = false;
                self.companion.selected_job = None;
                self.companion.pending_compaction = false;
                self.companion.expanded_category = None;
                self.companion.selected_turn = None;
                self.companion.shell = None;
                self.companion.path = None;
                self.companion.turn = None;
                self.companion.full = false;
                self.companion.patch_scroll = ScrollHandle::new();
                self.companion.patch_layout = None;
                self.companion.expanded.clear();
                self.companion.guardrail_details.clear();
                self.companion.guardrail_filter = crate::companion::GuardrailDecisionFilter::All;
            }
            self.read_companion_tab(same_session && self.companion.owner.is_some());
        } else if entering {
            self.read_companion_tab(false);
        }
        if let Some(Snapshot {
            activity: Read::Ready(activity),
            ..
        }) = self.companion_data()
        {
            let running = activity
                .children
                .iter()
                .any(|child| child.status == "running")
                || activity
                    .shells
                    .iter()
                    .any(|shell| shell.status == "running");
            self.companion.running_children = running;
        }
        if let Some(data) = self.companion_data()
            && self.companion.owner.as_ref() == Some(&data.owner)
        {
            let ids = data.loaded_children(&self.state);
            if self.companion.children != ids {
                let refresh = data.cost_children != ids;
                let owner = data.owner.clone();
                self.companion.children = ids;
                if refresh {
                    self.write(Intent::ReadCompanion(Request {
                        owner,
                        query: Query::Accounting(Account::Children),
                    }));
                }
            }
        }
        if self.inspector_open()
            && self.visible_companion_tab() == Tab::Context
            && self.companion.usage_dock.is_none()
        {
            self.sync_child_context();
            self.sync_context_turn();
        }
        if self.companion.state.tab == Tab::Running
            && !matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Reconnecting
            )
            && !self.running_tab_available()
            && (self.companion.owner.is_none()
                || matches!(
                    self.companion_data(),
                    Some(Snapshot {
                        activity: Read::Ready(_),
                        ..
                    })
                ))
        {
            self.companion.state.tab = Tab::Activity;
        }
    }

    pub(super) fn handle_companion(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.state.page != Page::Chat {
            self.companion.pending_open.defer_if_awaiting(action);
            return;
        }
        if is_deferred_open(&action) {
            self.apply_companion_open(action, window, cx);
            return;
        }
        if self.state.project_panel && matches!(action, Action::Toggle | Action::Context) {
            self.write(Intent::ProjectPanel(false));
        }
        if matches!(action, Action::Toggle | Action::Context) {
            self.quick_panel = None;
        }
        let was_open = self.inspector_open();
        let previous = self.visible_companion_tab();
        let was_usage_dock = self.companion.usage_dock.is_some();
        let action = if self.companion.reading && !self.companion.state.open {
            match action {
                Action::Toggle | Action::Close => {
                    self.reading_action(super::reading::Action::Right, window, cx);
                    return;
                }
                Action::Context => Action::Tab(Tab::Context),
                other => other,
            }
        } else {
            action
        };
        let change = match action {
            Action::Toggle => {
                let next = self.companion.state.toggle();
                if !self.companion.state.open {
                    self.close_usage_dock();
                }
                Some(next)
            }
            Action::Close => {
                self.close_usage_dock();
                Some(self.companion.state.set_open(false))
            }
            Action::Context if self.companion.owner.is_none() => {
                self.close_usage_dock();
                Some(self.companion.state.show(Tab::Context))
            }
            Action::Context => {
                self.close_usage_dock();
                Some(self.companion.state.context())
            }
            Action::Show(_) | Action::OpenContextScreen(_) | Action::OpenUsageScreen(_) => {
                unreachable!("deferred open actions are handled by apply_companion_open")
            }
            Action::UsageDock(dock_action) => {
                use usage_dock::DockAction;
                match dock_action {
                    DockAction::Range(range) => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.set_range(range, &mut self.companion.usage_ranges);
                        }
                        self.write(Intent::Usage(crate::usage::Control::SetLedgerRange(range)));
                        self.read_companion(Query::DockProjects(range));
                        None
                    }
                    DockAction::Metric(metric) => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.set_metric(metric);
                        }
                        self.write(Intent::Usage(crate::usage::Control::SetLedgerMetric(
                            metric,
                        )));
                        None
                    }
                    DockAction::ToggleQuotas => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.toggle_quotas();
                        }
                        self.write(Intent::Usage(crate::usage::Control::ToggleLedgerQuotas));
                        None
                    }
                    DockAction::ToggleQuotaProvider(key) => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.toggle_quota_provider(key);
                        }
                        None
                    }
                    DockAction::SelectBar(index) => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.select_bar(index);
                        }
                        None
                    }
                    DockAction::Project(key) => {
                        if let Some(dock) = &mut self.companion.usage_dock {
                            dock.project = (dock.project.as_ref() != Some(&key)).then_some(key);
                        }
                        None
                    }
                    DockAction::Refresh => {
                        self.write(Intent::Usage(crate::usage::Control::Refresh));
                        None
                    }
                    DockAction::AllReports => {
                        if let Some((range, metric, quotas_open)) = self
                            .companion
                            .usage_dock
                            .as_ref()
                            .map(|dock| (dock.range, dock.metric, dock.quotas_open))
                        {
                            self.write(Intent::Usage(crate::usage::Control::Select(
                                crate::usage::View::Overview,
                            )));
                            self.write(Intent::Usage(crate::usage::Control::SetLedgerRange(range)));
                            self.write(Intent::Usage(crate::usage::Control::SetLedgerMetric(
                                metric,
                            )));
                            self.write(Intent::Usage(crate::usage::Control::SetLedgerQuotasOpen(
                                quotas_open,
                            )));
                        }
                        self.dispatch(Intent::Show(Page::Usage));
                        None
                    }
                    DockAction::OpenContext => {
                        self.close_usage_dock();
                        Some(self.companion.state.show(Tab::Context))
                    }
                }
            }
            Action::InspectGoal => {
                self.goal_command(String::new(), window, cx);
                return;
            }
            Action::GoalReady(owner, objective) => {
                if Owner::current(&self.state) == Some(owner)
                    && self.draft.goal().as_ref() == Some(&objective)
                {
                    self.goal_command(objective, window, cx);
                }
                return;
            }
            Action::Tab(tab) => {
                self.close_usage_dock();
                self.companion.tab_menu = false;
                self.companion
                    .state
                    .select(tab, self.running_tab_available());
                None
            }
            Action::TabMenu => {
                self.companion.tab_menu = !self.companion.tab_menu;
                None
            }
            Action::Refresh => {
                self.read_companion_tab(true);
                if self.companion.owner.is_some() {
                    self.dispatch(Intent::Refresh);
                }
                None
            }
            Action::RetryContextReport(owner) => {
                if was_open
                    && previous == Tab::Context
                    && self.opening_session.is_none()
                    && self.companion.owner.as_ref() == Some(&owner)
                    && owner.can_retry_context_report(&self.state)
                {
                    self.dispatch(Intent::Refresh);
                }
                None
            }
            Action::Read(query) => {
                self.read_companion(query);
                None
            }
            Action::Review(key) => {
                if was_open && previous == Tab::Review {
                    self.open_inspector_review(key, window, cx);
                }
                None
            }
            Action::SubmitReviewText(key) => {
                if self.inspector_review_open()
                    && !self.field_text("request-field-0").trim().is_empty()
                {
                    self.submit_form(key, window, cx);
                }
                None
            }
            Action::SideChats(owner) => {
                if was_open
                    && previous == Tab::Activity
                    && self.opening_session.is_none()
                    && self.state.chat.selected_session.as_ref() == Some(&owner.session)
                    && Owner::current(&self.state).as_ref() == Some(&owner)
                {
                    self.open_session_screen(74, window, cx);
                }
                return;
            }
            Action::FollowActivity(owner, key) => {
                self.follow_activity(owner, key, window, cx);
                return;
            }
            Action::InspectShell(owner, id, session) => {
                if was_open
                    && matches!(previous, Tab::Activity | Tab::Running)
                    && self.opening_session.is_none()
                    && self.state.chat.selected_session.as_ref() == Some(&owner.session)
                    && Owner::current(&self.state).as_ref() == Some(&owner)
                    && let Some(data) = self.companion_data().filter(|data| data.owner == owner)
                    && let Read::Ready(activity) = &data.activity
                    && activity
                        .shells
                        .iter()
                        .any(|row| row.id == id && row.owner_session_id == session)
                {
                    self.handle_companion(Action::Shell(Some(id)), window, cx);
                }
                return;
            }
            Action::ChildDetails(id) => {
                self.companion.expanded_child =
                    (self.companion.expanded_child.as_ref() != Some(&id)).then_some(id);
                None
            }
            Action::SelectContextSource(source) => {
                self.companion.expanded.retain(|key| *key != CONTEXT_SOURCE);
                self.companion.pending_child = false;
                self.companion.pending_compaction = false;
                self.companion.selected_job = None;
                self.companion.selected_source = source;
                self.sync_child_context();
                self.companion.expanded_category = None;
                self.companion.selected_turn = None;
                None
            }
            Action::ToggleContextCategory(id) => {
                self.companion.expanded_category =
                    (self.companion.expanded_category != Some(id)).then_some(id);
                None
            }
            Action::SelectContextTurn(turn) => {
                self.companion.selected_turn = turn;
                self.companion.selected_job = None;
                self.companion.pending_compaction = false;
                self.sync_context_turn();
                None
            }
            Action::Shell(shell) => {
                self.companion.state.tab = Tab::Activity;
                self.companion.shell = shell.clone();
                if let Some(id) = shell {
                    self.read_companion(Query::Shell { id, cursor: None });
                }
                None
            }
            Action::File(path) => {
                if self.companion_full_changes() {
                    if path.as_deref().is_some_and(|path| {
                        self.captured_files()
                            .is_some_and(|files| files.iter().any(|file| file.path == path))
                    }) {
                        self.companion.path = path;
                        self.reveal_selected_patch();
                    }
                } else {
                    self.companion.path = path;
                }
                None
            }
            Action::Navigate(owner, target) => {
                let parent = matches!(&target, SessionNavigation::Parent(_));
                if self.opening_session.is_none()
                    && (parent || (was_open && matches!(previous, Tab::Activity | Tab::Running)))
                    && let Some(intent) =
                        crate::companion::navigation_intent(&self.state, &owner, target)
                {
                    self.hide_companion_preview();
                    self.dispatch(intent);
                }
                None
            }
            Action::Turn(turn) => {
                self.companion.expanded.retain(|label| *label != "Scope");
                self.companion.turn = turn;
                if self.companion_full_changes() {
                    self.companion
                        .patch_scroll
                        .set_offset(gpui::point(px(0.), px(0.)));
                    self.reveal_selected_patch();
                } else {
                    self.companion.path = None;
                }
                None
            }
            Action::FullChanges if self.companion_page() => {
                self.companion.page = None;
                self.companion.full = false;
                self.screen_index.sidebar = None;
                window.focus(&self.companion.focus, cx);
                None
            }
            Action::FullChanges => {
                self.companion.full = !self.companion.full;
                if self.companion.reading {
                    self.companion.state.open = self.companion.full;
                }
                self.companion.patch_layout = None;
                if self.companion_full_changes() {
                    self.reveal_selected_patch();
                }
                window.focus(&self.companion.full_toggle, cx);
                None
            }
            Action::Disclosure(label) => {
                if self.companion.expanded.contains(&label) {
                    self.companion.expanded.retain(|item| *item != label);
                    if label == POLICY_TITLE {
                        self.reset_goal_draft();
                        self.companion.autonomy_draft = None;
                    }
                } else {
                    self.companion.expanded.push(label);
                }
                None
            }
            Action::ResetGoalDraft => {
                self.reset_goal_draft();
                None
            }
            Action::StageAutonomy(owner, category, mode) => {
                if was_open
                    && previous == Tab::Context
                    && self.companion.expanded.contains(&POLICY_TITLE)
                    && Owner::current(&self.state).as_ref() == Some(&owner)
                    && let Some(reported) = self
                        .current_companion_policy()
                        .and_then(SessionPolicy::modes)
                {
                    let (baseline, mut staged) = self
                        .companion
                        .autonomy_draft
                        .unwrap_or((reported, reported));
                    if baseline == reported
                        && let Some(choice) = staged.0.get_mut(category)
                    {
                        *choice = mode;
                        self.companion.autonomy_draft = Some((baseline, staged));
                    }
                }
                None
            }
            Action::ResetAutonomyDraft => {
                self.companion.autonomy_draft = None;
                None
            }
            Action::SaveAutonomyDefault(owner, category, reset) => {
                if let Some(intent) = self.autonomy_default_intent(&owner, category, reset) {
                    self.write(intent);
                }
                None
            }
            Action::ChangePolicy(owner, change) => {
                if was_open
                    && previous == Tab::Context
                    && self.policy_draft_matches(&change)
                    && let Some(intent) =
                        crate::companion::policy_intent(&self.state, &owner, change.clone())
                {
                    if crate::view::is_top_priority_manage(&change) {
                        self.notice = None;
                        if self.write(intent)
                            && matches!(change, ui::SessionManage::ApplyAutonomy { .. })
                        {
                            self.companion.autonomy_draft = None;
                        }
                    } else {
                        let resets_goal = matches!(
                            &change,
                            ui::SessionManage::StopGoal { .. }
                                | ui::SessionManage::CompleteGoal { .. }
                        );
                        self.prompt(
                            "Confirm Session action",
                            &change.prompt(),
                            &["Cancel", "Confirm"],
                            window,
                            cx,
                            move |root, _, _| {
                                if root.inspector_open()
                                    && root.visible_companion_tab() == Tab::Context
                                    && root.policy_draft_matches(&change)
                                    && crate::companion::policy_intent(&root.state, &owner, change)
                                        .as_ref()
                                        == Some(&intent)
                                    && root.write(intent)
                                    && resets_goal
                                {
                                    root.reset_goal_draft();
                                }
                            },
                        );
                    }
                }
                None
            }
            Action::GuardrailDetails(key) => {
                if was_open && previous == Tab::Context {
                    if self.companion.guardrail_details.contains(&key) {
                        self.companion.guardrail_details.retain(|open| open != &key);
                    } else {
                        self.companion.guardrail_details.push(key);
                    }
                }
                None
            }
            Action::GuardrailFilter(filter) => {
                if was_open && previous == Tab::Context {
                    self.companion.guardrail_filter = filter;
                }
                None
            }
        };
        if let Some(change) = change {
            self.handle(super::Action::Presentation(change), window, cx);
        }
        let open = self.inspector_open();
        let tab = self.visible_companion_tab();
        if (was_open && !open) || tab != previous {
            self.park_hidden_review();
            self.reset_goal_draft();
            self.companion.autonomy_draft = None;
            self.hide_companion_preview();
        }
        if open
            && (!was_open
                || tab != previous
                || (was_usage_dock && self.companion.usage_dock.is_none()))
        {
            if !was_open {
                self.companion.focus_open(window, cx);
            }
            if let Some(dock) = &self.companion.usage_dock {
                self.read_companion(Query::DockProjects(dock.range));
            } else {
                self.read_companion_tab(false);
                if tab == Tab::Context {
                    self.sync_child_context();
                    self.sync_context_turn();
                }
            }
        } else if was_open && !open {
            self.companion.full = false;
            self.companion.page = None;
            if !self.atelier_workspace()
                && let Some(owner) = self.companion.owner.clone()
            {
                self.write(Intent::CloseCompanion(owner));
            }
            self.companion.focus_closed(window, cx);
        }
        if tab != previous
            || was_open != open
            || was_usage_dock != self.companion.usage_dock.is_some()
        {
            self.sync_workbench();
        }
    }

    pub(super) fn apply_companion_open(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.state.page != Page::Chat {
            self.companion.pending_open.defer_if_awaiting(action);
            return;
        }
        if self.state.project_panel {
            self.write(Intent::ProjectPanel(false));
        }
        self.quick_panel = None;
        let was_open = self.inspector_open();
        let previous = self.visible_companion_tab();
        self.companion.running_requested = matches!(action, Action::Show(Tab::Running));
        let is_context_screen = matches!(action, Action::OpenContextScreen(_));
        if is_context_screen {
            self.companion.pending_child = matches!(action, Action::OpenContextScreen(40));
            self.companion.pending_compaction = matches!(action, Action::OpenContextScreen(41));
            self.companion.selected_job = None;
        }
        let is_usage_screen = matches!(action, Action::OpenUsageScreen(_));
        let was_usage_dock = self.companion.usage_dock.is_some();
        let action = if self.companion.reading && !self.companion.state.open {
            match action {
                Action::Show(tab) => Action::Tab(tab),
                Action::OpenContextScreen(id) => {
                    let first_child = self.companion_data().and_then(|data| match &data.activity {
                        Read::Ready(activity) => activity
                            .children
                            .first()
                            .map(|child| child.session_id.clone()),
                        _ => None,
                    });
                    let first_compaction =
                        view::displayable(&self.state.chat.context, &self.state.connection)
                            .and_then(Option::as_ref)
                            .and_then(|report| {
                                report
                                    .history
                                    .iter()
                                    .enumerate()
                                    .find(|(_, point)| point.is_compaction())
                                    .map(|(index, _)| index)
                            });
                    apply_context_screen(
                        &mut self.companion.selected_source,
                        &mut self.companion.expanded_category,
                        &mut self.companion.selected_turn,
                        id,
                        first_child,
                        first_compaction,
                    );
                    Action::Tab(Tab::Context)
                }
                other => other,
            }
        } else {
            action
        };
        let change = match action {
            Action::Show(tab) => {
                self.close_usage_dock();
                Some(self.companion.state.show(tab))
            }
            Action::OpenContextScreen(id) => {
                self.close_usage_dock();
                let first_child = self.companion_data().and_then(|data| match &data.activity {
                    Read::Ready(activity) => activity
                        .children
                        .first()
                        .map(|child| child.session_id.clone()),
                    _ => None,
                });
                let first_compaction =
                    view::displayable(&self.state.chat.context, &self.state.connection)
                        .and_then(Option::as_ref)
                        .and_then(|report| {
                            report
                                .history
                                .iter()
                                .enumerate()
                                .find(|(_, point)| point.is_compaction())
                                .map(|(index, _)| index)
                        });
                apply_context_screen(
                    &mut self.companion.selected_source,
                    &mut self.companion.expanded_category,
                    &mut self.companion.selected_turn,
                    id,
                    first_child,
                    first_compaction,
                );
                Some(self.companion.state.show(Tab::Context))
            }
            Action::OpenUsageScreen(id) => {
                if let Some(dock) = &mut self.companion.usage_dock {
                    if !dock.apply_screen(id, self.companion.usage_ranges) {
                        return;
                    }
                } else if let Some(dock) =
                    usage_dock::State::for_screen(id, self.companion.usage_ranges)
                {
                    self.companion.usage_dock = Some(dock);
                } else {
                    return;
                }
                if let Some((range, metric, quotas_open)) = self
                    .companion
                    .usage_dock
                    .as_ref()
                    .map(|dock| (dock.range, dock.metric, dock.quotas_open))
                {
                    self.companion.usage_dock_synced = true;
                    self.write(Intent::UsageDock(true));
                    self.write(Intent::Usage(crate::usage::Control::Select(
                        crate::usage::View::Overview,
                    )));
                    self.write(Intent::Usage(crate::usage::Control::SetLedgerRange(range)));
                    self.write(Intent::Usage(crate::usage::Control::SetLedgerMetric(
                        metric,
                    )));
                    self.write(Intent::Usage(crate::usage::Control::SetLedgerQuotasOpen(
                        quotas_open,
                    )));
                }
                Some(self.companion.state.set_open(true))
            }
            Action::Tab(tab) => {
                self.close_usage_dock();
                self.companion.tab_menu = false;
                self.companion
                    .state
                    .select(tab, self.running_tab_available());
                None
            }
            _ => return,
        };
        if let Some(change) = change {
            self.apply_presentation(change, cx);
        }
        let open = self.inspector_open();
        let tab = self.visible_companion_tab();
        if (was_open && !open) || tab != previous {
            self.park_hidden_review();
            self.reset_goal_draft();
            self.companion.autonomy_draft = None;
            self.hide_companion_preview();
        }
        if open
            && (!was_open
                || tab != previous
                || is_context_screen
                || is_usage_screen
                || (was_usage_dock && self.companion.usage_dock.is_none()))
        {
            if !was_open {
                self.companion.focus_open(window, cx);
            }
            if let Some(dock) = &self.companion.usage_dock {
                self.read_companion(Query::DockProjects(dock.range));
            } else {
                self.read_companion_tab(false);
                if tab == Tab::Context {
                    self.sync_child_context();
                    self.sync_context_turn();
                }
            }
        }
        if tab != previous
            || was_open != open
            || was_usage_dock != self.companion.usage_dock.is_some()
        {
            self.sync_workbench();
        }
    }

    pub(super) fn show_docked_preview(&mut self, window: &mut Window, cx: &mut App) {
        if self.companion.docked {
            let open = self.companion.state.open;
            self.companion.state.open = true;
            self.companion.state.tab = Tab::Activity;
            if !open {
                self.companion.focus_open(window, cx);
            }
            self.read_companion_tab(false);
        }
    }

    fn companion_button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        selected: Option<bool>,
        action: Action,
    ) -> gpui::Stateful<Div> {
        self.button(id, label, selected, super::Action::Companion(action))
            .bg(rgb(gpui_view::frame_palette().sheet))
    }

    pub(super) fn companion_toggle_focus(&self) -> &gpui::FocusHandle {
        &self.companion.toggle
    }

    pub(super) fn companion_panel(
        &mut self,
        palette: presentation::ShellPalette,
        available: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Stateful<Div> {
        let tab = self.visible_companion_tab();
        let full = self.companion_full_changes();
        if full {
            let prefs = self.appearance.diff;
            let layout = (available, prefs);
            if let Some(previous) = self.companion.patch_layout.replace(layout)
                && previous != layout
            {
                let scroll = &self.companion.patch_scroll;
                let anchored = self
                    .selected_patch_index(previous.1.single)
                    .and_then(|index| scroll.bounds_for_item(index))
                    .is_some_and(|item| {
                        (item.top() + scroll.offset().y - scroll.bounds().top()).abs() <= px(1.)
                    });
                if previous.1.single != prefs.single || anchored {
                    self.reveal_selected_patch();
                }
            }
        }
        if tab == Tab::Context
            && let Some((baseline, staged)) = self.companion.autonomy_draft
            && baseline != staged
            && self
                .current_companion_policy()
                .and_then(SessionPolicy::modes)
                == Some(staged)
        {
            self.companion.autonomy_draft = None;
        }
        let goal_field = if tab == Tab::Context
            && !self.state.session_action.busy
            && self.companion.expanded.contains(&POLICY_TITLE)
            && let Some(policy) = self.current_companion_policy()
        {
            let goal = policy.goal.clone();
            if !self.inputs.contains_key(GOAL_FIELD)
                || goal.as_ref().is_some_and(|(text, status)| {
                    status == "active" && self.field_text(GOAL_FIELD).trim() == text
                })
            {
                self.companion.goal_revision = policy.revision;
                self.companion.goal_baseline = goal;
            }
            let initial = self
                .companion
                .goal_baseline
                .as_ref()
                .map_or("", |goal| goal.0.as_str())
                .to_owned();
            Some(self.field(GOAL_FIELD, "Goal", &initial, None, window, cx))
        } else {
            None
        };
        let data = self.companion_data();
        let usage_scroll = self
            .companion
            .usage_dock
            .as_ref()
            .map(|dock| dock.scroll.clone());
        let usage_mode = usage_scroll.is_some();
        let content = if let Some(dock) = &self.companion.usage_dock {
            let sender = self.sender.clone();
            column().child(usage_dock::render(
                dock,
                usage_dock::Data {
                    usage: &self.state.usage,
                    projects: self
                        .companion_data()
                        .filter(|data| self.companion.owner.as_ref() == Some(&data.owner))
                        .and_then(|data| data.projects.as_ref())
                        .filter(|(range, _)| *range == dock.range)
                        .map(|(_, rows)| rows),
                },
                self.state.connection.revision(),
                palette,
                Rc::new(move |dock_action| {
                    let _ =
                        sender.try_send(super::Action::Companion(Action::UsageDock(dock_action)));
                }),
                window,
                cx,
            ))
        } else if self.state.chat.session.is_none() && self.opening_session.is_none() {
            if let (Tab::Changes, Some(screen)) = (tab, self.files_panel.active) {
                column()
                    .gap_2()
                    .child(super::panels::caps(screen.label(), palette))
                    .child("Select a Session to inspect its files and results.")
                    .child(self.button(
                        "files-select-session",
                        format!("Choose Session for {}", screen.label()),
                        None,
                        super::Action::Intent(Intent::Show(Page::Sessions)),
                    ))
            } else {
                let empty_probe = match tab {
                    Tab::Activity | Tab::Running => "companion-activity-empty",
                    Tab::Review => "companion-review-empty",
                    Tab::Changes => "companion-changes-empty",
                    Tab::Context => "companion-context-empty",
                };
                column()
                    .scene_probe(empty_probe)
                    .when(matches!(tab, Tab::Activity | Tab::Running), |body| {
                        body.p_3()
                    })
                    .child(empty_state(tab.new_chat_text()))
            }
        } else if self.companion.owner.is_none() && data.is_none() {
            column().child(status(
                "Session details are unavailable until the Session is connected.",
                false,
            ))
        } else {
            match tab {
                Tab::Activity | Tab::Running => self.companion_activity(data, tab, palette),
                Tab::Review => self.companion_review(window, cx),
                Tab::Changes if self.files_panel.active.is_some() => {
                    column().child(self.files_panel_view(palette, available, window, cx))
                }
                Tab::Changes => {
                    let changes = self.companion_changes(data, palette, available);
                    if self.companion.reading && !full {
                        self.recorded_activity(changes, palette)
                    } else {
                        changes
                    }
                }
                Tab::Context => self.companion_context(data, palette, goal_field),
            }
        };
        if self.companion_page() {
            let title = self
                .files_panel
                .active
                .map_or("Files & results", crate::files::Screen::label);
            let page = column()
                .w_full()
                .max_w(px(924.))
                .mx_auto()
                .pt(px(48.))
                .pb(px(36.))
                .gap(px(20.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(screen_index::v3_head("Files & results", title, palette))
                        .child(self.button(
                            "companion-page-dock",
                            "Show in side panel",
                            None,
                            super::Action::Companion(Action::FullChanges),
                        )),
                )
                .child(content);
            return scroll_panel("files-results-page", page).track_focus(&self.companion.focus);
        }
        let sender = self.sender.clone();
        let system = window.text_system().clone();
        let mut style = window.text_style();
        style.font_weight = gpui::FontWeight::SEMIBOLD;
        let font = style.font();
        let measure = Rc::new(move |label: &str| {
            let run = gpui::TextRun {
                len: label.len(),
                font: font.clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(system.layout_line(label, px(12.), &[run], None).width)
        });
        surface(
            &self.companion.focus,
            Surface {
                context_scroll: self.companion.context_scroll.clone(),
                usage_scroll,
                measure,
                selected: tab,
                usage_mode,
                narrow: !full && available < 400.,
                width: available,
                tab_menu: self.companion.tab_menu,
                running: self.running_tab_available(),
                review_count: crate::view::displayable(
                    &self.state.chat.requests,
                    &self.state.connection,
                )
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| {
                            matches!(item.kind, ui::RequestKind::Review(_))
                                && !view::is_suppressed_recovery_question(item, items)
                        })
                        .count()
                }),
                full,
                palette,
            },
            content,
            Rc::new(move |action| {
                let _ = sender.try_send(super::Action::Companion(action));
            }),
        )
        .when(!self.companion.docked && !full, |pane| {
            pane.shadow(shell::lifted(palette))
        })
    }

    fn companion_review(&mut self, window: &mut Window, cx: &mut App) -> Div {
        let palette = self.window_palette(window);
        let mut body = column()
            .child(
                shell::text_action(
                    self.button(
                        "companion-team-review",
                        "Team review",
                        None,
                        super::Action::OpenScreen(88),
                    ),
                    palette,
                )
                .px_0(),
            )
            .child(panels::caps("Decision queue", palette));
        let requests = match &self.state.chat.requests {
            Read::Unavailable => return body.child("Reviews unavailable."),
            Read::Loading => return body.child("Loading reviews…"),
            Read::Failed(error) => return body.child(status(error, true)),
            Read::Ready(requests) => requests.clone(),
        };
        let current = self.state.connection.revision() == Some(requests.revision);
        if !current {
            if !matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Reconnecting
            ) {
                return body.child("Reviews unavailable.");
            }
            body = body.child("Reconnecting · Last confirmed");
        }
        let mut reviews = requests
            .value
            .iter()
            .filter(|item| {
                matches!(item.kind, ui::RequestKind::Review(_))
                    && !view::is_suppressed_recovery_question(item, &requests.value)
            })
            .peekable();
        if reviews.peek().is_none() {
            return body.child("No pending reviews.");
        }
        let now = shell::now_ms();
        for item in reviews {
            let key = gpui_view::RequestKey::new(requests.revision, item);
            let selected = self.inspector_review_open()
                && self
                    .request
                    .as_ref()
                    .is_some_and(|editor| editor.key == key);
            let owner = self
                .state
                .chat
                .session
                .iter()
                .chain(
                    view::displayable(&self.state.sessions, &self.state.connection)
                        .into_iter()
                        .flat_map(|rail| &rail.items),
                )
                .find(|row| row.id == item.owner_session_id)
                .map_or("Unnamed Session", |row| row.title.as_str());
            let label = format!(
                "{} · {}",
                view::request_kind_label(&item.kind),
                view::safe_text(owner)
            );
            let id = format!("review-{}-{}", item.owner_session_id, item.id);
            let (title, asked) = waiting_title(item);
            let mut row = column()
                .gap_1()
                .py_2()
                .border_t_1()
                .border_color(rgb(palette.divider));
            if current {
                let action = if selected {
                    super::Action::CloseRequest
                } else {
                    super::Action::Companion(Action::Review(key))
                };
                row = row.child(
                    self.button(
                        id,
                        format!("{} {label}", if selected { "⌄" } else { "›" }),
                        None,
                        action,
                    )
                    .bg(rgb(palette.sheet))
                    .aria_label(format!("{label} · {title}"))
                    .aria_expanded(selected)
                    .min_h(px(28.))
                    .px_0()
                    .text_color(rgb(palette.ink)),
                );
            } else {
                row = row.child(label);
            }
            row = row.child(
                div()
                    .min_w_0()
                    .map(|line| {
                        if asked {
                            line.truncate()
                        } else {
                            line.whitespace_normal()
                        }
                    })
                    .child(title),
            );
            if !selected
                || !self
                    .request
                    .as_ref()
                    .is_some_and(|editor| editor.review_status.is_some())
            {
                row = row.child(shell::state_label(
                    review_waiting(item.created, now),
                    shell::Tone::Waiting,
                    palette,
                ));
            }
            if selected && current {
                row = row.child(self.request_panel(window, cx));
            }
            body = body.child(row);
        }
        body
    }

    fn companion_activity(
        &self,
        data: Option<&Snapshot>,
        tab: Tab,
        palette: presentation::ShellPalette,
    ) -> Div {
        let running = tab == Tab::Running;
        let failed = matches!(
            data,
            Some(Snapshot {
                activity: Read::Failed(_),
                ..
            })
        );
        let refresh = || {
            shell::text_action(
                self.companion_button(
                    "refresh-companion-activity",
                    "Refresh",
                    None,
                    Action::Refresh,
                ),
                palette,
            )
        };
        let heading = div()
            .scene_probe("companion-activity-heading")
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .when_else(
                running,
                |row| {
                    row.px_3()
                        .pt_1()
                        .pb(px(4.))
                        .min_h(px(40.))
                        .child(panels::caps("Live work", palette).min_w_0())
                },
                |row| {
                    row.flex_wrap().pt(px(20.)).child(activity::heading(
                        "activity-recent",
                        "Recent activity",
                        palette,
                    ))
                },
            )
            .when_else(
                matches!(
                    self.state.connection.phase,
                    ui::ConnectionPhase::Reconnecting
                ),
                |row| {
                    row.child(
                        div()
                            .scene_probe("companion-reconnecting")
                            .id("companion-reconnecting")
                            .when(running || failed, |status| {
                                status.min_h(px(presentation::tokens::CONTROL_SMALL))
                            })
                            .flex()
                            .items_center()
                            .role(Role::Status)
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("Reconnecting · Last confirmed"),
                    )
                },
                |row| row.when(running || failed, |row| row.child(refresh().flex_none())),
            );
        let mut body = if running {
            column().gap_2().px_3().pt_1().pb(px(16.))
        } else {
            column().gap(px(11.)).px(px(19.)).py(px(17.))
        };
        if !running && self.companion.docked {
            body = body.when_some(self.interaction_preview(), |body, preview| {
                body.child(preview)
            });
        }
        if running {
            body = body.child(heading);
        } else {
            body = self.recent_activity(body, heading, palette);
        }
        match data {
            Some(
                data @ Snapshot {
                    activity: Read::Ready(activity),
                    ..
                },
            ) => {
                let children = activity
                    .children
                    .iter()
                    .filter(|child| {
                        !running || crate::companion::activity_group(&child.status) == "Active"
                    })
                    .collect::<Vec<_>>();
                body = body.child(self.activity_group_link(
                    shell::OpsNavTarget::Subagents,
                    if running {
                        activity.active_total
                    } else {
                        activity.total
                    },
                    palette,
                ));
                let groups: &[&str] = if running {
                    &["Active"]
                } else {
                    &["Active", "Done", "Other reported states"]
                };
                let mut tasks = column().gap(px(2.));
                let owner = &data.owner;
                for &group in groups {
                    let members = children
                        .iter()
                        .copied()
                        .filter(|child| crate::companion::activity_group(&child.status) == group)
                        .collect::<Vec<_>>();
                    if group == "Other reported states" && members.is_empty() {
                        continue;
                    }
                    let count = if group == "Active" {
                        format!(
                            "Active · {} loaded · {} reported",
                            members.len(),
                            activity.active_total
                        )
                    } else {
                        format!("{group} · {} loaded", members.len())
                    };
                    tasks = tasks.child(panels::caps(&count, palette).py(px(3.)));
                    for child in members {
                        let child_title = view::safe_text(&child.title);
                        let child_status = view::safe_text(&crate::companion::words(&child.status));
                        let (ink, dot) = match child.status.as_str() {
                            "starting" | "running" | "supervising" => {
                                (palette.current_ink, palette.accent_graphic)
                            }
                            "completed" => (palette.success_ink, palette.success_graphic),
                            "failed" | "lost" => (palette.danger_ink, palette.danger_graphic),
                            "waiting" | "cancelling" => {
                                (palette.warning_ink, palette.warning_graphic)
                            }
                            _ => (palette.secondary_ink, palette.tertiary_ink),
                        };
                        let expanded =
                            self.companion.expanded_child.as_ref() == Some(&child.session_id);
                        let sender = self.sender.clone();
                        let id = child.session_id.clone();
                        let summary = activity::task_row(
                            icons::Icon::Bot,
                            &child_title,
                            &child_status,
                            child.created.filter(|_| child.status == "running"),
                            (ink, dot),
                            expanded,
                            palette,
                        );
                        let toggle = gpui_view::action_button_with_body(
                            format!("companion-child-{}", child.session_id),
                            summary,
                            format!("{child_title} · {child_status}"),
                            None,
                            Rc::new(move || {
                                let _ = sender.try_send(super::Action::Companion(
                                    Action::ChildDetails(id.clone()),
                                ));
                            }),
                        )
                        .bg(rgb(palette.sheet))
                        .aria_expanded(expanded)
                        .min_h(px(66.))
                        .rounded(px(10.))
                        .px_0()
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette));
                        let mut row = column()
                            .gap_1()
                            .border_t_1()
                            .border_color(rgb(palette.divider))
                            .child(toggle);
                        if expanded {
                            for value in [&child.agent, &child.model].into_iter().flatten() {
                                row = row.child(
                                    shell::mono()
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(view::safe_text(value)),
                                );
                            }
                        }
                        if running || expanded {
                            for value in [&child.progress, &child.question].into_iter().flatten() {
                                row = row.child(view::safe_text(value));
                            }
                        }
                        if expanded {
                            row = row.child(
                                shell::text_action(
                                    self.companion_button(
                                        format!("open-companion-child-{}", child.session_id),
                                        "Open child session",
                                        None,
                                        Action::Navigate(
                                            owner.clone(),
                                            SessionNavigation::ActivityChild(
                                                child.session_id.clone(),
                                            ),
                                        ),
                                    ),
                                    palette,
                                )
                                .px_0(),
                            );
                        }
                        tasks = tasks.child(row);
                    }
                }
                body = self.more_activity(body.child(tasks), data);

                let shells = activity
                    .shells
                    .iter()
                    .filter(|shell| !running || shell.status == "running")
                    .collect::<Vec<_>>();
                body = body.child(self.activity_group_link(
                    shell::OpsNavTarget::Shells,
                    shells.len() as u64,
                    palette,
                ));
                let has_shells = !shells.is_empty();
                if !has_shells {
                    body = body.child(if running {
                        "No running shells in the loaded results."
                    } else {
                        "No attributed shells in the loaded results."
                    });
                }
                let mut shell_rows = column().gap(px(2.));
                for (index, shell) in shells.into_iter().enumerate() {
                    let open = !running && self.companion.shell.as_ref() == Some(&shell.id);
                    let child = activity
                        .children
                        .iter()
                        .find(|child| child.session_id == shell.owner_session_id);
                    let owner_title = child.map(|child| &child.title).or_else(|| {
                        self.state
                            .chat
                            .session
                            .as_ref()
                            .filter(|row| row.id == shell.owner_session_id)
                            .map(|row| &row.title)
                    });
                    let Some(owner_title) = owner_title else {
                        continue;
                    };
                    let owner_title = view::safe_text(owner_title);
                    let detail = format!(
                        "{} · {owner_title}",
                        view::safe_text(&crate::companion::words(&shell.status))
                    );
                    let output = match &data.shell {
                        Read::Ready(output)
                            if output.id == shell.id && output.owner == shell.owner_session_id =>
                        {
                            Some(output)
                        }
                        _ => None,
                    };
                    let label = output
                        .map(|output| view::safe_text(&output.command))
                        .unwrap_or_else(|| {
                            shell.pid.map_or_else(
                                || format!("Shell {}", index + 1),
                                |pid| format!("Shell · PID {pid}"),
                            )
                        });
                    let action = if open {
                        Action::Shell(None)
                    } else {
                        Action::InspectShell(
                            data.owner.clone(),
                            shell.id.clone(),
                            shell.owner_session_id.clone(),
                        )
                    };
                    let sender = self.sender.clone();
                    let tone = if shell.status == "running" {
                        (palette.current_ink, palette.accent_graphic)
                    } else {
                        (palette.secondary_ink, palette.tertiary_ink)
                    };
                    shell_rows = shell_rows.child(
                        gpui_view::action_button_with_body(
                            format!("companion-shell-{}", shell.id),
                            activity::task_row(
                                icons::Icon::Terminal,
                                &label,
                                &detail,
                                output
                                    .filter(|_| shell.status == "running")
                                    .map(|output| output.started),
                                tone,
                                open,
                                palette,
                            ),
                            format!(
                                "{label} · {detail} · {} shell output",
                                if open { "Close" } else { "Open" }
                            ),
                            None,
                            Rc::new(move || {
                                let _ = sender.try_send(super::Action::Companion(action.clone()));
                            }),
                        )
                        .bg(rgb(palette.sheet))
                        .aria_expanded(open)
                        .px_0()
                        .rounded(px(10.))
                        .min_h(px(66.))
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
                    );
                    if open && let Some(child) = child {
                        shell_rows = shell_rows.child(shell::text_action(
                            self.companion_button(
                                format!("activity-shell-owner-{}", shell.id),
                                format!("Open {owner_title}"),
                                None,
                                Action::Navigate(
                                    data.owner.clone(),
                                    SessionNavigation::ActivityChild(child.session_id.clone()),
                                ),
                            ),
                            palette,
                        ));
                    }
                }
                if has_shells {
                    body = body.child(shell_rows);
                }
                if activity.unattributed_shell_count > 0 {
                    body = body.child(format!(
                        "{} shells without Session attribution are not included.",
                        activity.unattributed_shell_count
                    ));
                }
            }
            Some(Snapshot {
                activity: Read::Failed(error),
                ..
            }) => body = body.child(status(error, true)),
            Some(Snapshot {
                activity: Read::Unavailable,
                ..
            }) => body = body.child("Activity unavailable."),
            _ => {
                body = body.child(status(
                    if running {
                        "Reading running work…"
                    } else {
                        "Reading activity…"
                    },
                    false,
                ))
            }
        }
        if running {
            for (id, label, target) in RUNNING_LINKS {
                body = body.child(ops_link(&self.sender, id, label, target, palette));
            }
        }
        if !running && let Some(id) = &self.companion.shell {
            body = body
                .child(panels::caps("Shell output", palette))
                .child(self.companion_button(
                    "close-shell-output",
                    "Close shell output",
                    None,
                    Action::Shell(None),
                ));
            let selected = data.and_then(|data| match &data.activity {
                Read::Ready(activity) => activity.shells.iter().find(|row| &row.id == id),
                _ => None,
            });
            match data.map(|data| &data.shell) {
                Some(Read::Ready(shell))
                    if &shell.id == id
                        && selected.is_some_and(|row| row.owner_session_id == shell.owner) =>
                {
                    body = body
                        .child(view::safe_text(&shell.command))
                        .child(
                            shell::mono()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(view::safe_text(&shell.directory)),
                        )
                        .child({
                            let mut details = format!(
                                "{} · Started: {}",
                                view::safe_text(&shell.status),
                                shell.started
                            );
                            if let Some(end) = shell.completed {
                                details.push_str(&format!(" · Completed: {end}"));
                            }
                            if let Some(pid) = shell.pid {
                                details.push_str(&format!(" · PID: {pid}"));
                            }
                            shell::mono()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(details)
                        })
                        .when_some(shell.exit, |body, value| {
                            body.child(format!("Exit code: {value}"))
                        })
                        .child(
                            shell::mono()
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .p_3()
                                .rounded(px(6.))
                                .bg(rgb(palette.recess))
                                .child(if shell.output.is_empty() {
                                    "No shell output recorded.".to_owned()
                                } else {
                                    view::safe_text(&shell.output)
                                }),
                        );
                    if shell.truncated {
                        body = body.child(status("The backend truncated shell output.", false));
                    }
                    if shell.cursor < shell.size {
                        body = body.child(self.companion_button(
                            "more-shell-output",
                            "Load more shell output",
                            None,
                            Action::Read(Query::Shell {
                                id: id.clone(),
                                cursor: Some(shell.cursor),
                            }),
                        ));
                    }
                }
                Some(Read::Failed(error)) => {
                    body = body.child(status(error, true)).child(self.companion_button(
                        "retry-shell-output",
                        "Retry shell output",
                        None,
                        Action::Read(Query::Shell {
                            id: id.clone(),
                            cursor: None,
                        }),
                    ))
                }
                _ if selected.is_none() => {
                    body = body.child(status("Shell is no longer in the loaded results.", false))
                }
                _ => body = body.child(status("Reading shell output…", false)),
            }
        }
        let mut extra = column().gap(px(11.));
        if !running
            && !failed
            && !matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Reconnecting
            )
        {
            extra = extra.child(refresh().px_0());
        }
        if !running && let Some(Read::Ready(activity)) = data.map(|data| &data.activity) {
            extra = self.loaded_children(extra, activity);
        }
        extra = extra.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(panels::caps("Bridge activity", palette))
                .child(
                    shell::text_action(
                        self.companion_button(
                            "refresh-bridges",
                            "Refresh bridges",
                            None,
                            Action::Read(Query::Bridges),
                        ),
                        palette,
                    )
                    .px_0(),
                ),
        );
        match data.map(|data| &data.bridges) {
            Some(Read::Ready(sections)) => {
                for section in sections {
                    extra = self.companion_section(extra, section, false);
                }
            }
            Some(Read::Failed(error)) => extra = extra.child(status(error, true)),
            Some(Read::Unavailable) => extra = extra.child("Bridge status unavailable."),
            _ => extra = extra.child(status("Reading bridge status…", false)),
        }
        body = body.child(super::settings_pages::PrefMore::new(
            "activity-more",
            vec![extra.into_any_element()],
            palette,
        ));
        body.when(self.state.connection.revision().is_none(), |body| {
            body.child(view::connection_status(&self.state.connection))
        })
    }

    fn loaded_children(&self, mut body: Div, activity: &crate::workspace::Activity) -> Div {
        let Some(owner) = self.companion_data().map(|data| &data.owner) else {
            return body;
        };
        let rows = view::displayable(&self.state.sessions, &self.state.connection);
        if let Some(rail) = rows {
            body = body.child(panels::caps("Child Sessions", gpui_view::frame_palette()));
            let mut count = 0;
            for row in rail
                .items
                .iter()
                .filter(|row| row.parent_id.as_ref() == Some(&owner.session))
            {
                if activity
                    .children
                    .iter()
                    .any(|child| child.session_id == row.id)
                {
                    continue;
                }
                count += 1;
                let state = if !row.status_known {
                    "Status not reported"
                } else if row.running {
                    "Running"
                } else if row.waiting {
                    "Waiting"
                } else {
                    "Idle"
                };
                body = body.child(self.companion_button(
                    format!("companion-session-{}", row.id),
                    format!("{} · {state}", view::safe_text(&row.title)),
                    None,
                    Action::Navigate(
                        owner.clone(),
                        SessionNavigation::ListedChild(row.id.clone()),
                    ),
                ));
            }
            if count == 0 {
                body = body.child("No additional child Sessions in the loaded list.");
            }
            body
        } else if let Read::Failed(error) = &self.state.sessions {
            body.child(status(error, true))
        } else {
            body.child(status("Reading child Sessions…", false))
        }
    }

    fn context_footer(
        &self,
        cache: Option<&crate::companion::StepCache>,
        cost: &str,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        let hit = cache.map_or_else(
            || "No cache data yet".to_owned(),
            |cache| {
                cache.hit_tenths.map_or_else(
                    || "not reported".to_owned(),
                    |tenths| format!("{}.{}%", tenths / 10, tenths % 10),
                )
            },
        );
        column()
            .id("companion-context-footer")
            .scene_probe("companion-context-footer")
            .debug_selector(|| "companion-context-footer".into())
            .border_t_1()
            .border_color(rgb(palette.subtle))
            .pt_2()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_3()
                    .child(footer_value(
                        "companion-context-cache-hit",
                        "Cache hit",
                        &hit,
                        palette,
                    ))
                    .child(footer_value(
                        "companion-context-session-cost",
                        "Session cost",
                        cost,
                        palette,
                    ))
                    .child(ops_link(
                        &self.sender,
                        "companion-context-usage",
                        "Usage ↗",
                        shell::OpsNavTarget::Usage,
                        palette,
                    )),
            )
            .child(ops_link(
                &self.sender,
                "companion-context-compare",
                "Compare subagents",
                shell::OpsNavTarget::Subagents,
                palette,
            ))
    }

    fn more_activity(&self, mut body: Div, data: &Snapshot) -> Div {
        if let Read::Failed(error) = &data.more {
            body = body.child(status(error, true));
        }
        if let Read::Ready(activity) = &data.activity
            && let Some(cursor) = &activity.subagent_next
        {
            if data.more == Read::Loading {
                body = body.child(status("Reading more subagents…", false));
            } else {
                body = body.child(self.companion_button(
                    "more-companion-children",
                    "Load more subagents",
                    None,
                    Action::Read(Query::More(cursor.clone())),
                ));
            }
        }
        body
    }

    fn compaction_pages(
        &self,
        newest: &Result<crate::companion::Compactions, String>,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        let (Ok(newest), Some(data)) = (newest, self.companion_data()) else {
            return compaction_lines(newest.as_ref().map(|page| page.jobs.as_slice()), palette);
        };
        let pages = &data.compactions;
        let shown = pages.page.as_ref().unwrap_or(newest);
        let mut body = compaction_lines(Ok(&shown.jobs), palette).children(
            newest
                .original
                .as_ref()
                .map(|original| status(original, false)),
        );
        if pages.page.is_some() {
            body = body.child(status(
                &format!(
                    "Page {} · {} of {} completed are on other pages",
                    pages.places.len() + 1,
                    shown.completed_elsewhere,
                    shown.completed
                ),
                false,
            ));
        }
        if let Some(error) = &pages.error {
            body = body.child(
                status(
                    &format!("These compactions could not be read: {error}"),
                    true,
                )
                .text_color(rgb(palette.danger_ink)),
            );
            return body.children(pages.asked.clone().map(|places| {
                self.companion_button(
                    "retry-companion-compactions",
                    "Try again",
                    None,
                    Action::Read(Query::Compactions(places)),
                )
            }));
        }
        if pages.asked.is_some() {
            return body.child(status("Reading compactions…", false));
        }
        let step = |id, label, places: Option<Vec<String>>| {
            places.map(|places| {
                self.companion_button(id, label, None, Action::Read(Query::Compactions(places)))
            })
        };
        body.children(step(
            "older-companion-compactions",
            "Show older compactions",
            pages.older(newest),
        ))
        .children(step(
            "newer-companion-compactions",
            "Show newer compactions",
            pages.newer(),
        ))
    }

    fn inspector_disclosure(
        &self,
        key: &'static str,
        caption: &str,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        let open = self.companion.expanded.contains(&key);
        let selector = matches!(key, "Scope" | "View" | CONTEXT_SOURCE);
        let sender = self.sender.clone();
        let id = match key {
            "Scope" => "companion-scope",
            CONTEXT_SOURCE => "companion-context-source",
            "View" => "companion-changes-view",
            "Estimated input" => "companion-estimated-input",
            "Diagnostics" => "companion-diagnostics",
            "Compaction history" => "companion-compactions",
            "Guardrail decisions" => "companion-guardrails",
            POLICY_TITLE => "companion-policy",
            "Retained transcript messages" => "companion-retained-transcript",
            _ => key,
        };
        let line = div()
            .flex()
            .min_w_0()
            .w_full()
            .gap_2()
            .items_center()
            .when(selector, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_color(rgb(palette.secondary_ink))
                        .child(key),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(selector, |text| text.text_right())
                    .child(caption.to_owned()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(palette.secondary_ink))
                    .child(if open || selector { "▾" } else { "▸" }),
            );
        gpui_view::action_button_with_body(
            id.into(),
            line,
            if selector {
                format!("{key}: {caption}")
            } else {
                caption.to_owned()
            },
            None,
            Rc::new(move || {
                let _ = sender.try_send(super::Action::Companion(Action::Disclosure(key)));
            }),
        )
        .bg(rgb(palette.sheet))
        .aria_expanded(open)
        .w_full()
        .min_w_0()
        .min_h(px(if selector { 34. } else { 40. }))
        .flex()
        .items_center()
        .px_0()
        .rounded_none()
        .border_t_1()
        .border_color(rgb(palette.subtle))
        .when(selector, |button| {
            button
                .px_3()
                .bg(rgb(palette.recess))
                .border_1()
                .border_color(rgb(palette.field_edge))
        })
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
    }

    fn companion_changes(
        &self,
        data: Option<&Snapshot>,
        palette: presentation::ShellPalette,
        available: f32,
    ) -> Div {
        let full = self.companion_full_changes();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .child(
                shell::text_action(
                    self.button(
                        "compare-companion-revisions",
                        "Compare revisions",
                        None,
                        super::Action::OpenScreen(97),
                    ),
                    palette,
                )
                .px_0(),
            )
            .child(
                shell::text_action(
                    self.companion_button(
                        "refresh-companion-changes",
                        "Refresh",
                        None,
                        Action::Refresh,
                    )
                    .aria_label("Refresh changes"),
                    palette,
                )
                .px_0(),
            )
            .child(
                shell::text_action(
                    self.companion_button(
                        "full-companion-changes",
                        if full {
                            "Compact changes view"
                        } else {
                            "Open full changes page"
                        },
                        None,
                        Action::FullChanges,
                    )
                    .track_focus(&self.companion.full_toggle),
                    palette,
                )
                .px_0(),
            );
        let mut body = column()
            .gap_1()
            .text_size(px(13.))
            .line_height(px(20.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .child(panels::caps("Captured changes", palette))
                    .child(actions),
            );
        let prefs = self.appearance.diff;
        let files_width = crate::companion::full_diff_navigation_width(prefs.view, available - 1.);
        let display = PatchDisplay {
            view: prefs.view,
            wrap: prefs.wrap,
            available: if full {
                available - 1. - files_width
            } else {
                // Compact content has two 12-point insets and a leading border.
                available - 25.
            },
            palette,
        };
        let mut filters = column().gap_0();
        let mut selected_turn = false;
        let mut scope = "Entire Session".to_owned();
        let show_turns = full || self.companion.expanded.contains(&"Scope");
        match data.map(|data| &data.changes) {
            Some(Read::Ready(changes)) => {
                let selected = changes
                    .turns
                    .iter()
                    .enumerate()
                    .find(|(_, turn)| self.companion.turn.as_ref() == Some(&turn.id));
                if let Some((index, entry)) = selected {
                    selected_turn = true;
                    scope = entry.label(index + 1);
                } else if self.companion.turn.is_some() {
                    body = body.child(status("Turn unavailable · Entire Session", false));
                }
                if show_turns {
                    filters = filters.child(self.companion_button(
                        "all-companion-changes",
                        "Entire Session",
                        Some(!selected_turn),
                        Action::Turn(None),
                    ));
                    for (index, entry) in changes.turns.iter().enumerate().rev() {
                        let selected = self.companion.turn.as_ref() == Some(&entry.id);
                        filters = filters.child(
                            self.companion_button(
                                format!("companion-turn-{index}"),
                                entry.label(index + 1),
                                Some(selected),
                                Action::Turn(Some(entry.id.clone())),
                            )
                            .min_w_0()
                            .min_h(px(32.))
                            .border_t_1()
                            .border_color(rgb(palette.subtle))
                            .when(selected, |row| row.bg(rgb(palette.selected))),
                        );
                    }
                }
                if changes.partial {
                    filters = filters.child(status("First 50 captured inputs", false));
                }
            }
            Some(Read::Failed(error)) => {
                body = body.child(
                    status(
                        &format!("Filters failed · {error}. Showing Session changes."),
                        true,
                    )
                    .text_color(rgb(palette.danger_ink)),
                );
            }
            Some(Read::Loading) => body = body.child(status("Reading captured turns…", false)),
            Some(Read::Unavailable) | None => {
                body = body.child(status("Turn filters unavailable · Entire Session", false));
            }
        }
        if !selected_turn && self.captured_files().is_some_and(|files| !files.is_empty()) {
            body = body.child(status(ENTIRE_SESSION_LISTS, false));
        }
        if !full {
            body = body.child(self.inspector_disclosure("Scope", &scope, palette));
            if show_turns {
                body = body.child(filters);
            }
            let view = match prefs.view {
                presentation::DiffView::Auto => "Automatic",
                presentation::DiffView::Split => "Split",
                presentation::DiffView::Unified => "Unified",
            };
            body = body.child(self.inspector_disclosure("View", view, palette));
            if self.companion.expanded.contains(&"View") {
                body = body.child(self.companion_diff_controls(false));
            }
            body = body.child(
                panels::caps("Changed files", palette)
                    .mt_2()
                    .pt_3()
                    .pb_1()
                    .border_t_1()
                    .border_color(rgb(palette.subtle)),
            );
            return self.compact_changes(body, display, selected_turn);
        }
        body = body.child(self.companion_diff_controls(true));
        if self.captured_files().is_none() {
            body = body.child(match &self.state.chat.files {
                Read::Failed(error) => status(error, true),
                Read::Loading => status("Reading captured changes…", false),
                _ => status("Captured changes unavailable.", false),
            });
        }
        let empty = if selected_turn {
            "No captured changes for this turn."
        } else {
            "No file changes yet."
        };
        let mut choices = column().child(title("Changed files")).child(filters);
        let mut patch_groups = Vec::new();
        if let Some(files) = self.captured_files() {
            if files.is_empty() {
                choices = choices.child(empty);
            }
            let (selected, patches) = crate::companion::captured_diff_scope(
                files,
                self.companion.path.as_deref(),
                prefs.single,
            );
            if prefs.tree {
                let indexed = files
                    .iter()
                    .map(|file| (file.path.as_str(), file))
                    .collect::<HashMap<_, _>>();
                let paths = files
                    .iter()
                    .map(|file| file.path.as_str())
                    .collect::<Vec<_>>();
                choices = choices.child(self.change_tree(
                    &presentation::diff_file_tree(&paths),
                    &indexed,
                    selected,
                ));
            } else {
                for file in files {
                    choices = self.change_row(choices, file, &file.path, selected);
                }
            }
            for file in patches {
                patch_groups.push(
                    column()
                        .child(title(&view::safe_text(&file.path)).px_3())
                        .child(display_patch(&file.path, &file.patch, display)),
                );
            }
        }
        column()
            .size_full()
            .min_h_0()
            .gap_0()
            .child(
                body.flex_none()
                    .p_3()
                    .border_b_1()
                    .border_color(rgb(palette.subtle)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        div()
                            .id("captured-diff-files")
                            .scene_probe("captured-diff-files")
                            .role(Role::Navigation)
                            .aria_label("Changed files")
                            .w(px(files_width))
                            .min_h_0()
                            .flex_none()
                            .overflow_y_scroll()
                            .border_r_1()
                            .border_color(rgb(palette.subtle))
                            .child(choices.p_3()),
                    )
                    .child(full_patch_region(
                        &self.companion.patch_scroll,
                        patch_groups,
                    )),
            )
    }

    fn change_tree(
        &self,
        nodes: &[presentation::DiffFileNode],
        files: &HashMap<&str, &crate::workspace::FileChange>,
        selected: Option<&str>,
    ) -> Div {
        let mut rows = column();
        for node in nodes {
            if let Some(path) = node.path.as_deref()
                && let Some(file) = files.get(path)
            {
                rows = self.change_row(rows, file, &node.name, selected);
            }
            if !node.children.is_empty() {
                if node.path.is_none() {
                    rows = rows.child(crate::view::folder_label(&node.name));
                }
                rows = rows.child(self.change_tree(&node.children, files, selected).pl_3());
            }
        }
        rows
    }

    fn change_row(
        &self,
        body: Div,
        file: &crate::workspace::FileChange,
        label: &str,
        selected: Option<&str>,
    ) -> Div {
        let path = &file.path;
        let gap = if file.latest_only {
            " · latest change only"
        } else {
            ""
        };
        body.child(
            self.companion_button(
                format!("companion-file-{path}"),
                format!(
                    "{} · +{} −{}{gap}",
                    view::safe_text(label),
                    file.additions,
                    file.deletions
                ),
                Some(selected == Some(path.as_str())),
                Action::File(Some(path.clone())),
            )
            .aria_label(format!(
                "{} · +{} −{}{gap}",
                view::safe_text(path),
                file.additions,
                file.deletions
            )),
        )
    }

    fn companion_diff_controls(&self, full: bool) -> impl IntoElement + use<> {
        let sender = self.sender.clone();
        changes_display_controls(
            self.appearance.diff,
            full,
            Rc::new(move |change| {
                let _ = sender.try_send(super::Action::Presentation(change));
                if !full {
                    let _ = sender.try_send(super::Action::Companion(Action::Disclosure("View")));
                }
            }),
        )
    }

    fn compact_changes(&self, mut body: Div, display: PatchDisplay, selected_turn: bool) -> Div {
        if let Some(files) = self.captured_files() {
            if files.is_empty() {
                return body.child(if selected_turn {
                    "No captured changes for this turn."
                } else {
                    "No file changes yet."
                });
            }
            for file in files {
                body = body.child(compact_change_row(
                    &self.sender,
                    self.companion.path.as_deref(),
                    display,
                    &file.path,
                    &file.patch,
                    Some((file.additions, file.deletions)),
                ));
                if file.latest_only {
                    body = body.child(status(
                        "Latest change only for some edits of this file.",
                        false,
                    ));
                }
            }
            return body;
        }
        if let Read::Failed(error) = &self.state.chat.files {
            body = body.child(status(error, true).text_color(rgb(display.palette.danger_ink)));
        }
        let Some(origins) = crate::captured_origin::current(&self.state) else {
            return match &self.state.chat.captured_origins {
                Read::Failed(error) => body.child(status(error, true)),
                _ if matches!(self.state.chat.files, Read::Failed(_)) => body,
                Read::Loading => body.child(status("Reading captured changes…", false)),
                _ if matches!(self.state.chat.files, Read::Loading) => {
                    body.child(status("Reading captured changes…", false))
                }
                _ => body.child(status("Captured changes unavailable.", false)),
            };
        };
        if origins.partial {
            body = body.child(status("Partial capture", false));
        }
        if origins.groups.is_empty() {
            return body.child("No file changes yet.");
        }
        captured_change_rows(
            body,
            &origins.groups,
            self.companion.path.as_deref(),
            &self.sender,
            display,
        )
    }

    fn companion_context(
        &self,
        data: Option<&Snapshot>,
        palette: presentation::ShellPalette,
        goal_field: Option<AnyElement>,
    ) -> Div {
        const CACHE: &str = "Latest response cache";
        const DIAGNOSTICS: &str = "Diagnostics";
        const COMPACTIONS: &str = "Compaction history";
        const GUARDRAILS: &str = "Guardrail decisions";
        const RETAINED: &str = "Retained transcript messages";
        let chat = &self.state.chat;
        let transcript = view::displayable(&chat.context_transcript, &self.state.connection);
        let header = |label: &str, action, issue: Option<&str>| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    column()
                        .min_w_0()
                        .gap_0()
                        .child(context_heading(label, palette))
                        .when_some(issue, |column, issue| {
                            column.child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(rgb(palette.warning_ink))
                                    .child(issue.to_owned()),
                            )
                        }),
                )
                .child(action)
        };
        let mut body = column()
            .gap_0()
            .text_size(px(13.))
            .line_height(px(20.))
            .child(header(
                "Current context",
                div()
                    .flex()
                    .items_center()
                    .child(
                        self.icon_button(
                            "companion-usage",
                            "Open usage",
                            super::icons::Icon::Gauge,
                            palette,
                            super::Action::Intent(Intent::Show(Page::Usage)),
                        )
                        .bg(rgb(palette.sheet)),
                    )
                    .child(self.icon_button(
                        "refresh-context",
                        "Refresh insights",
                        super::icons::Icon::Refresh,
                        palette,
                        super::Action::Companion(Action::Refresh),
                    )),
                chat.transcript_refresh_error
                    .as_ref()
                    .map(|_| "Refresh failed. Showing the last confirmed values."),
            ));
        let children = data
            .and_then(|data| match &data.activity {
                Read::Ready(activity) => Some(activity.children.as_slice()),
                _ => None,
            })
            .unwrap_or(&[]);
        let active_child = self
            .companion
            .selected_source
            .as_deref()
            .and_then(|id| children.iter().find(|child| child.session_id == id));
        if !children.is_empty() {
            let current = active_child.map_or_else(
                || "Session".to_owned(),
                |child| view::safe_text(&child.title),
            );
            body = body.child(self.inspector_disclosure(CONTEXT_SOURCE, &current, palette));
        }
        if !children.is_empty() && self.companion.expanded.contains(&CONTEXT_SOURCE) {
            let mut switcher = div()
                .id("companion-context-source-row")
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .pb_2()
                .child(
                    self.companion_button(
                        "companion-context-source-parent",
                        "Session",
                        None,
                        Action::SelectContextSource(None),
                    )
                    .px_2()
                    .bg(rgb(if active_child.is_none() {
                        palette.selected
                    } else {
                        palette.sheet
                    })),
                );
            for child in children {
                let selected =
                    active_child.is_some_and(|current| current.session_id == child.session_id);
                let label = view::safe_text(&child.title);
                switcher = switcher.child(
                    self.companion_button(
                        format!("companion-context-source-{}", child.session_id),
                        label,
                        None,
                        Action::SelectContextSource(Some(child.session_id.clone())),
                    )
                    .px_2()
                    .bg(rgb(if selected {
                        palette.selected
                    } else {
                        palette.sheet
                    })),
                );
            }
            body = body.child(switcher);
        }
        let sender = self.sender.clone();
        let on_toggle_category: Rc<dyn Fn(&'static str)> = Rc::new(move |id| {
            let _ = sender.try_send(super::Action::Companion(Action::ToggleContextCategory(id)));
        });
        let sender = self.sender.clone();
        let on_select_turn: Rc<dyn Fn(Option<usize>)> = Rc::new(move |turn| {
            let _ = sender.try_send(super::Action::Companion(Action::SelectContextTurn(turn)));
        });
        if let Some(child) = active_child {
            body = body.child(
                column()
                    .id("companion-context-child-card")
                    .gap_1()
                    .pb_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(view::safe_text(&child.title)),
                    )
                    .children(
                        [&child.agent, &child.model]
                            .into_iter()
                            .flatten()
                            .map(|value| {
                                shell::mono()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(view::safe_text(value))
                            }),
                    )
                    .child(
                        shell::text_action(
                            self.companion_button(
                                "companion-context-back-to-session",
                                "Back to session",
                                None,
                                Action::SelectContextSource(None),
                            ),
                            palette,
                        )
                        .px_0(),
                    )
                    .when_some(data.map(|data| &data.owner), |card, owner| {
                        card.child(
                            shell::text_action(
                                self.companion_button(
                                    format!("companion-context-open-child-{}", child.session_id),
                                    "Open child session",
                                    None,
                                    Action::Navigate(
                                        owner.clone(),
                                        SessionNavigation::ActivityChild(child.session_id.clone()),
                                    ),
                                ),
                                palette,
                            )
                            .px_0(),
                        )
                    }),
            );
            let loaded = data
                .filter(|data| self.companion.owner.as_ref() == Some(&data.owner))
                .and_then(|data| data.child_context.as_ref())
                .filter(|(id, _)| id == &child.session_id);
            return match loaded {
                Some((_, Read::Ready(context))) => {
                    let body = match &context.report {
                        Some(report) => body.child(context_overview(
                            report,
                            &ContextSources::default(),
                            self.companion.expanded_category,
                            self.companion.selected_turn,
                            on_toggle_category,
                            on_select_turn,
                            palette,
                        )),
                        None => body.child(status(
                            crate::companion::ContextReport::empty_history_caption(),
                            false,
                        )),
                    };
                    let cost = context.cost.as_ref().map_or_else(
                        || "Cost not reported".to_owned(),
                        crate::usage::Spend::label,
                    );
                    body.child(context_metric("Session cost", &cost, palette))
                        .child(step_cache_rows(context.cache.as_ref(), palette))
                }
                Some((_, Read::Failed(error))) => {
                    body.child(status(&view::safe_text(error), true)).child(
                        shell::text_action(
                            self.companion_button(
                                format!("companion-context-retry-{}", child.session_id),
                                "Retry",
                                None,
                                Action::Read(Query::ChildContext(child.session_id.clone())),
                            ),
                            palette,
                        )
                        .px_0(),
                    )
                }
                _ => body.child(status("Reading agent context…", false)),
            };
        }
        match view::displayable(&chat.context, &self.state.connection) {
            Some(Some(report)) => {
                body = body.child(context_overview(
                    report,
                    &ContextSources::read(
                        chat,
                        self.current_companion_policy()
                            .and_then(|policy| policy.goal.clone()),
                    ),
                    self.companion.expanded_category,
                    self.companion.selected_turn,
                    on_toggle_category,
                    on_select_turn,
                    palette,
                ));
            }
            Some(None) => {
                body = body.child(unreported_context_overview(
                    status(
                        crate::companion::ContextReport::empty_history_caption(),
                        false,
                    )
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink)),
                    None,
                    crate::companion::ContextReport::empty_history_caption(),
                    self.companion.expanded_category,
                    on_toggle_category,
                    palette,
                ));
            }
            None => {
                if let Read::Failed(error) = &chat.context {
                    let retry = if let Some(owner) = &self.companion.owner
                        && self.opening_session.is_none()
                        && owner.can_retry_context_report(&self.state)
                    {
                        Some(
                            shell::text_action(
                                self.companion_button(
                                    "retry-context-report",
                                    "Refresh context",
                                    None,
                                    Action::RetryContextReport(owner.clone()),
                                ),
                                palette,
                            )
                            .px_0()
                            .into_any_element(),
                        )
                    } else {
                        None
                    };
                    body = body.child(unreported_context_overview(
                        status(&format!("Could not read Context: {error}"), true)
                            .text_size(px(12.))
                            .text_color(rgb(palette.danger_ink)),
                        retry,
                        "Context measurements could not be read.",
                        self.companion.expanded_category,
                        on_toggle_category,
                        palette,
                    ));
                } else if matches!(chat.context, Read::Loading) {
                    body = body.child(unreported_context_overview(
                        status("Reading context measurements", false)
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink)),
                        None,
                        "Reading context measurements…",
                        self.companion.expanded_category,
                        on_toggle_category,
                        palette,
                    ));
                } else {
                    body = body.child(unreported_context_overview(
                        status(
                            "Context is not loaded. Use Refresh insights to read it.",
                            false,
                        )
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink)),
                        None,
                        crate::companion::ContextReport::empty_history_caption(),
                        self.companion.expanded_category,
                        on_toggle_category,
                        palette,
                    ));
                }
            }
        }
        let cost = data
            .and_then(|data| data.accounting[Account::Session as usize].value.as_ref())
            .and_then(|section| section.pairs())
            .and_then(|pairs| {
                pairs
                    .into_iter()
                    .find(|(label, _)| label == "Recorded cost")
            })
            .map_or_else(|| "No cost recorded".to_owned(), |(_, value)| value);
        body = body.child(self.context_footer(
            transcript.and_then(|data| data.cache.as_ref()),
            &cost,
            palette,
        ));
        body = body.child(self.inspector_disclosure(CONTEXT_MORE, "More", palette));
        let shown = body;
        let mut body = column();
        let retained = |metric: Option<&crate::companion::Metric>| {
            metric.is_some_and(|metric| metric.value.is_some() && metric.error.is_some())
        };
        let own = data.map(|data| &data.accounting[Account::Session as usize]);
        let mut notices: Vec<AnyElement> = Vec::new();
        let failed = |label: &str| {
            div().id(format!("usage-notice-{label}")).child(
                status(
                    &format!("The latest {label} read failed. Showing the last confirmed values."),
                    true,
                )
                .text_color(rgb(palette.danger_ink))
                .pt_2(),
            )
        };
        if retained(own) {
            notices.push(failed("Session usage").into_any_element());
        }
        body = body.child(
            header(
                if retained(own) {
                    "Session usage · last confirmed"
                } else {
                    "Session usage"
                },
                div(),
                None,
            )
            .border_t_1()
            .border_color(rgb(palette.subtle))
            .pt_1(),
        );
        let connected = self.state.connection.revision().is_some();
        body = body.child(usage_rows(own, "Session usage", connected, palette));
        if let Some(family) = data
            .map(|data| &data.accounting[Account::Recursive as usize])
            .filter(|family| family.value.is_some() || family.error.is_some())
        {
            let label = family
                .value
                .as_ref()
                .map_or("Family usage", |section| section.label);
            let heading = if retained(Some(family)) {
                notices.push(failed(label).into_any_element());
                format!("{label} · last confirmed")
            } else {
                label.to_owned()
            };
            body = body
                .child(
                    context_heading(&heading, palette)
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(palette.subtle)),
                )
                .child(usage_rows(Some(family), label, connected, palette));
        }
        body = body
            .child(
                context_heading(CACHE, palette)
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(palette.subtle)),
            )
            .child(match transcript {
                Some(data) => step_cache_rows(data.cache.as_ref(), palette).into_any_element(),
                None => match &chat.context_transcript {
                    Read::Failed(error) => {
                        status(&format!("Could not read the response cache: {error}"), true)
                            .into_any_element()
                    }
                    Read::Loading => status("Reading the response cache", false).into_any_element(),
                    _ => status(NO_CACHE_COUNTS, false).into_any_element(),
                },
            });
        if let Some(data) = data {
            body = body
                .child(
                    context_heading("Child task costs", palette)
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(palette.subtle)),
                )
                .child(self.child_cost_table(data, palette));
            notices.extend(
                self.child_cost_notice(data, palette)
                    .map(IntoElement::into_any_element),
            );
            if data.accounting[Account::Children as usize].value.is_some() {
                body = self.more_activity(body, data);
            }
        }
        let context = match data.map(|data| &data.context) {
            Some(Read::Ready(context)) => Some(context),
            Some(Read::Failed(error)) => {
                body = body.child(
                    status(&format!("Could not read Session insights: {error}"), true)
                        .text_color(rgb(palette.danger_ink)),
                );
                None
            }
            Some(Read::Loading) => {
                body = body.child(status("Reading Session insights", false));
                None
            }
            Some(Read::Unavailable) | None => {
                body = body.child(status(
                    "Session insights are not loaded. Use Refresh insights to read them.",
                    false,
                ));
                None
            }
        };
        if let Some(context) = context {
            body = body.child(context_tasks(&context.tasks, palette));
        }
        body = body.child(self.inspector_disclosure(DIAGNOSTICS, DIAGNOSTICS, palette));
        if self.companion.expanded.contains(&DIAGNOSTICS) {
            let report =
                view::displayable(&chat.context, &self.state.connection).and_then(Option::as_ref);
            let (model, tokens) = crate::companion::diagnostics(
                report,
                transcript.and_then(|data| data.cache.as_ref()),
            );
            body = body.child(
                column()
                    .id("companion-diagnostics-detail")
                    .role(Role::Region)
                    .aria_label(DIAGNOSTICS)
                    .gap_0()
                    .pb_2()
                    .child(view::safe_text(&model))
                    .children(
                        tokens
                            .into_iter()
                            .map(|(label, value)| context_metric(label, &value, palette)),
                    ),
            );
        }
        if let Some(context) = context {
            body = body.child(self.inspector_disclosure(COMPACTIONS, COMPACTIONS, palette));
            if self.companion.expanded.contains(&COMPACTIONS) {
                body = body.child(self.compaction_pages(&context.compactions, palette));
            }
            body = body.child(self.inspector_disclosure(GUARDRAILS, GUARDRAILS, palette));
            if self.companion.expanded.contains(&GUARDRAILS) {
                body = body.child(self.companion_guardrail_history(&context.guardrails));
            }
        }
        if let Some(rows) = transcript.map(|data| &data.retained) {
            body = body.child(self.inspector_disclosure(RETAINED, RETAINED, palette));
            if self.companion.expanded.contains(&RETAINED) {
                let mut retained = column()
                    .id("companion-retained-transcript-list")
                    .role(Role::List)
                    .aria_label(RETAINED)
                    .child(format!("{} retained", rows.len()));
                for row in rows {
                    retained = retained.child(
                        div()
                            .id(format!("companion-retained-message-{}", row.id))
                            .role(Role::ListItem)
                            .child(format!(
                                "{} · {}",
                                view::safe_text(&row.role),
                                view::safe_text(&row.summary),
                            )),
                    );
                }
                body = body.child(retained);
            }
        }
        body = body.child(self.inspector_disclosure(POLICY_TITLE, POLICY_TITLE, palette));
        if self.companion.expanded.contains(&POLICY_TITLE) {
            body = self.companion_policy_footer(body, goal_field);
        }
        shown
            .when(self.companion.expanded.contains(&CONTEXT_MORE), |shown| {
                shown.child(body)
            })
            .children(notices)
    }

    pub(super) fn current_companion_completes_goal(&self) -> bool {
        matches!(
            self.companion_data().map(|data| &data.context),
            Some(Read::Ready(context)) if context.completes_goal
        )
    }

    pub(super) fn current_companion_policy(&self) -> Option<&SessionPolicy> {
        let Read::Ready(context) = &self.companion_data()?.context else {
            return None;
        };
        context.policy.as_ref().ok()
    }

    fn companion_policy_footer(&self, body: Div, goal_field: Option<AnyElement>) -> Div {
        let open = self.companion.expanded.contains(&POLICY_TITLE);
        let policy = self.current_companion_policy();
        let (goal, approval, detail) = SessionPolicy::labels(policy);
        let execution_label =
            policy.map_or("Execution · Unknown", |policy| policy.execution.label());
        let sender = self.sender.clone();
        let execution_sender = self.sender.clone();
        let footer = div()
            .id("companion-policy-footer")
            .role(Role::Group)
            .aria_label(POLICY_TITLE)
            .flex()
            .flex_wrap()
            .gap_1()
            .child(self.companion_button(
                "companion-policy-goal",
                goal,
                Some(open),
                Action::Disclosure(POLICY_TITLE),
            ))
            .child(gpui_view::action_button(
                "companion-policy-approval".into(),
                approval.into(),
                detail.clone(),
                Some(open),
                Rc::new(move || {
                    let _ =
                        sender.try_send(super::Action::Companion(Action::Disclosure(POLICY_TITLE)));
                }),
            ))
            .child(gpui_view::action_button(
                "companion-policy-execution".into(),
                execution_label.into(),
                format!("Execution mode: {execution_label}"),
                Some(open),
                Rc::new(move || {
                    let _ = execution_sender
                        .try_send(super::Action::Companion(Action::Disclosure(POLICY_TITLE)));
                }),
            ));
        let mut body = body.child(footer);
        if open {
            let mut panel = column().gap_1().child(title(POLICY_TITLE));
            if let Some(policy) = policy {
                let palette = gpui_view::frame_palette();
                panel = panel.child(
                    column()
                        .id("companion-policy-definitions")
                        .role(Role::List)
                        .aria_label(detail)
                        .gap_0()
                        .children(
                            policy
                                .definitions()
                                .into_iter()
                                .map(|(label, value)| context_metric(label, &value, palette)),
                        ),
                );
                if let Some((text, status, failure)) = &policy.goal_request
                    && status != "active"
                {
                    panel = panel.child(view::safe_text(&format!("Requested goal · {text}")));
                    if let Some(reason) = failure {
                        panel = panel.child(view::safe_text(&reason.replace('_', " ")));
                    }
                }
                if let Some((goal, _)) = &policy.goal {
                    panel = panel.child(view::safe_text(goal));
                }
                if let Some(accepted) = policy.goal_accepted_label(self.state.session_action.busy) {
                    panel = panel.child(view::safe_text(&accepted));
                }
                if let Some(note) = self.state.session_action.note.as_deref() {
                    panel = panel.child(status(note, true));
                }
                if let Some(owner) = &self.companion.owner {
                    if let Some(reported) = policy.modes() {
                        panel = panel.child(self.companion_autonomy_modes(owner, reported));
                    }
                    let mut execution_row =
                        div().flex().flex_wrap().gap_1().child(title("Execution"));
                    for mode in [ui::ExecutionMode::Sandboxed, ui::ExecutionMode::FullAccess] {
                        let change = ui::SessionManage::SetExecution {
                            expected: Some(policy.execution),
                            execution: mode,
                        };
                        let active = policy.execution == mode;
                        let button = if active {
                            gpui_view::action_button(
                                format!("companion-policy-execution-{}", mode.value()),
                                mode.label().into(),
                                format!("Execution {}", mode.label()),
                                Some(true),
                                Rc::new(|| {}),
                            )
                        } else {
                            self.companion_button(
                                format!("companion-policy-execution-{}", mode.value()),
                                mode.label(),
                                Some(false),
                                Action::ChangePolicy(owner.clone(), change),
                            )
                        };
                        execution_row = execution_row.child(button);
                    }
                    panel = panel.child(execution_row);
                    let deferral = ui::SessionManage::SetDeferral {
                        expected: policy.deferred,
                    };
                    if crate::companion::policy_intent(&self.state, owner, deferral.clone())
                        .is_some()
                    {
                        panel = panel.child(self.companion_button(
                            "companion-policy-defer",
                            if policy.deferred {
                                "Defer on"
                            } else {
                                "Defer off"
                            },
                            Some(policy.deferred),
                            Action::ChangePolicy(owner.clone(), deferral),
                        ));
                    }
                    if let Some(field) = goal_field {
                        panel = panel.child(title("Goal")).child(field);
                        let change = ui::SessionManage::SetGoal {
                            text: self.field_text(GOAL_FIELD).trim().to_owned(),
                            previous: self.companion.goal_baseline.clone(),
                            policy_revision: self.companion.goal_revision,
                        };
                        if crate::companion::policy_intent(&self.state, owner, change.clone())
                            .is_some()
                        {
                            panel = panel.child(self.companion_button(
                                "companion-policy-set-goal",
                                "Set goal",
                                None,
                                Action::ChangePolicy(owner.clone(), change),
                            ));
                        } else if policy.goal != self.companion.goal_baseline
                            || policy.revision != self.companion.goal_revision
                        {
                            panel = panel.child(self.companion_button(
                                "companion-policy-reload-goal",
                                "Reload goal",
                                None,
                                Action::ResetGoalDraft,
                            ));
                        }
                    }
                    if let Some((text, status)) = &policy.goal {
                        let stop = ui::SessionManage::StopGoal {
                            text: text.clone(),
                            status: status.clone(),
                        };
                        if crate::companion::policy_intent(&self.state, owner, stop.clone())
                            .is_some()
                        {
                            panel = panel.child(self.companion_button(
                                "companion-policy-stop-goal",
                                "Stop goal",
                                None,
                                Action::ChangePolicy(owner.clone(), stop),
                            ));
                        }
                    }
                }
            } else {
                let label = self
                    .companion_data()
                    .and_then(|data| match &data.context {
                        Read::Ready(context) => context.policy.as_ref().err().map(String::as_str),
                        Read::Failed(error) => Some(error.as_str()),
                        _ => None,
                    })
                    .unwrap_or("Reading Session policy…");
                panel = panel.child(view::safe_text(label));
            }
            body = body.child(panel);
        }
        body
    }

    fn companion_autonomy_modes(&self, owner: &Owner, reported: ui::AutonomyModes) -> Div {
        let (previous, modes) = self
            .companion
            .autonomy_draft
            .unwrap_or((reported, reported));
        let mut panel = column().gap_1();
        if previous != reported {
            return panel.child(self.companion_button(
                "companion-policy-reload-autonomy",
                "Reload autonomy",
                None,
                Action::ResetAutonomyDraft,
            ));
        }
        if self.state.session_action.busy {
            return panel;
        }
        for (index, category) in ui::AutonomyCategory::ALL.into_iter().enumerate() {
            let label = ["Permissions", "Guardrails", "Answers"][index];
            let mut row = div().flex().flex_wrap().gap_1().child(title(label));
            for (mode, mode_label) in [
                (ui::Autonomy::Manual, "Manual"),
                (ui::Autonomy::ApproveForMe, "Approve for me"),
                (ui::Autonomy::Auto, "Auto"),
            ] {
                let sender = self.sender.clone();
                let owner = owner.clone();
                row =
                    row.child(gpui_view::action_button(
                        format!("companion-policy-{label}-{}", mode.value()),
                        mode_label.into(),
                        format!("{label} {mode_label}"),
                        Some(modes.0[index] == mode),
                        Rc::new(move || {
                            let _ = sender.try_send(super::Action::Companion(
                                Action::StageAutonomy(owner.clone(), index, mode),
                            ));
                        }),
                    ));
            }
            let saved = self.companion_data().and_then(|data| match &data.context {
                Read::Ready(context) => context.defaults.as_ref().ok().copied(),
                _ => None,
            });
            panel = panel.child(row).child(saved.map_or_else(
                || "Saved default: Unknown".into(),
                |saved| format!("Saved default: {}", category.mode(saved).category_label()),
            ));
            for (reset, name) in [(false, "Save as default"), (true, "Reset default")] {
                if self
                    .autonomy_default_intent(owner, category, reset)
                    .is_some()
                {
                    panel = panel.child(self.companion_button(
                        format!("companion-policy-default-{label}-{reset}"),
                        name,
                        None,
                        Action::SaveAutonomyDefault(owner.clone(), category, reset),
                    ));
                }
            }
        }
        let change = ui::SessionManage::ApplyAutonomy { previous, modes };
        if self.companion.autonomy_draft.is_some()
            && crate::companion::policy_intent(&self.state, owner, change.clone()).is_some()
        {
            panel = panel.child(self.companion_button(
                "companion-policy-apply-autonomy",
                "Apply autonomy",
                None,
                Action::ChangePolicy(owner.clone(), change),
            ));
        }
        panel
    }

    fn child_cost_table(&self, data: &Snapshot, palette: presentation::ShellPalette) -> Div {
        let metric = &data.accounting[Account::Children as usize];
        let children = match &data.activity {
            Read::Ready(activity) => activity.children.as_slice(),
            _ => &[],
        };
        let body = column().gap_0();
        if data.cost_children.is_empty() {
            return body.child(status("No child tasks in this Session.", false));
        }
        let rows = metric
            .value
            .as_ref()
            .and_then(Section::child_costs)
            .unwrap_or_default();
        let mut table = column()
            .scene_probe("companion-child-costs")
            .id("companion-child-costs")
            .role(Role::Table)
            .aria_label("Child task costs")
            .gap_0()
            .child(
                div()
                    .id("companion-child-costs-header")
                    .role(Role::Row)
                    .flex()
                    .gap_x_2()
                    .py_1()
                    .text_color(rgb(palette.secondary_ink))
                    .child(panels::caps_label("Task", palette).flex_1())
                    .child(
                        panels::caps_label("Cost", palette)
                            .flex_none()
                            .w(px(72.))
                            .text_right(),
                    )
                    .child(
                        panels::caps_label("Status", palette)
                            .flex_none()
                            .w(px(88.))
                            .text_right(),
                    ),
            );
        for session in &data.cost_children {
            let child = children.iter().find(|child| &child.session_id == session);
            let name =
                child
                    .map(|child| child.title.as_str())
                    .or_else(|| match &self.state.sessions {
                        Read::Ready(rail) => rail
                            .value
                            .items
                            .iter()
                            .find(|row| &row.id == session)
                            .map(|row| row.title.as_str()),
                        _ => None,
                    });
            let cost = rows
                .iter()
                .find(|[id, _, _]| id == session)
                .map(|[_, cost, _]| (*cost).to_owned())
                .unwrap_or_else(|| {
                    if metric.error.is_some() {
                        "Could not load cost".into()
                    } else {
                        "Reading cost".into()
                    }
                });
            let state = child.map_or_else(
                || "Status not received".to_owned(),
                |child| child.status.replace('_', " "),
            );
            table = table.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "companion-child-cost-{session}"
                    )))
                    .role(Role::Row)
                    .aria_label(format!(
                        "{} · {cost} · {state}",
                        view::safe_text(name.unwrap_or(session))
                    ))
                    .flex()
                    .items_start()
                    .gap_x_2()
                    .min_w_0()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(palette.subtle))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(view::safe_text(name.unwrap_or(session))),
                    )
                    .child(div().flex_none().w(px(72.)).text_right().child(cost))
                    .child(
                        div()
                            .flex_none()
                            .w(px(88.))
                            .text_right()
                            .text_color(rgb(palette.secondary_ink))
                            .child(view::safe_text(&state)),
                    ),
            );
        }
        body.child(table)
    }

    fn child_cost_notice(
        &self,
        data: &Snapshot,
        palette: presentation::ShellPalette,
    ) -> Option<Div> {
        let error = data.accounting[Account::Children as usize].error.as_ref()?;
        Some(
            column()
                .pt_2()
                .child(
                    status(
                        &crate::companion::child_cost_failure(data.cost_children.len(), error),
                        true,
                    )
                    .text_color(rgb(palette.danger_ink)),
                )
                .child(
                    shell::text_action(
                        self.companion_button(
                            "retry-child-costs",
                            "Retry child costs",
                            None,
                            Action::Read(Query::Accounting(Account::Children)),
                        ),
                        palette,
                    )
                    .px_0(),
                ),
        )
    }

    fn companion_section(&self, body: Div, section: &Section, disclosure: bool) -> Div {
        let palette = gpui_view::frame_palette();
        if disclosure && let Err(error) = &section.data {
            return body.child(
                status(&format!("{} failed · {error}", section.label), true)
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(palette.subtle))
                    .text_color(rgb(palette.danger_ink)),
            );
        }
        let body = if disclosure {
            body.child(self.inspector_disclosure(section.label, section.label, palette))
        } else {
            body.child(title(section.label))
        };
        if !disclosure || self.companion.expanded.contains(&section.label) {
            body.child(match &section.data {
                Ok(data) => snapshot_value(data).into_any_element(),
                Err(error) => status(error, true).into_any_element(),
            })
        } else {
            body
        }
    }

    fn companion_guardrail_history(
        &self,
        history: &Result<crate::companion::GuardrailHistory, String>,
    ) -> gpui::Stateful<Div> {
        let mut body = column()
            .id("companion-guardrail-history")
            .role(Role::Region)
            .aria_label("Guardrail decisions")
            .child(title("Guardrail decisions"));
        let history = match history {
            Ok(history) => history,
            Err(error) => return body.child(status(error, true)),
        };
        if let Some(root) = &history.root {
            body = body.child(format!("Family root: {}", view::safe_text(root)));
        }
        match &history.decisions {
            None => body = body.child(status("Decision history is not reported.", false)),
            Some(rows) => {
                use crate::companion::GuardrailDecisionFilter;
                let active_filter = self.companion.guardrail_filter;
                let mut filters = div()
                    .id("companion-guardrail-filters")
                    .role(Role::Group)
                    .aria_label("Filter guardrail decisions")
                    .flex()
                    .flex_wrap()
                    .gap_1();
                for filter in GuardrailDecisionFilter::ALL {
                    let count = rows.iter().filter(|row| filter.matches(row)).count();
                    let id = match filter {
                        GuardrailDecisionFilter::All => "companion-guardrail-filter-all",
                        GuardrailDecisionFilter::Manual => "companion-guardrail-filter-manual",
                        GuardrailDecisionFilter::DecisionModel => {
                            "companion-guardrail-filter-decision-model"
                        }
                        GuardrailDecisionFilter::Coordinator => {
                            "companion-guardrail-filter-coordinator"
                        }
                        GuardrailDecisionFilter::Unknown => "companion-guardrail-filter-unknown",
                    };
                    filters = filters.child(self.companion_button(
                        id,
                        format!("{} ({count})", filter.label()),
                        Some(active_filter == filter),
                        Action::GuardrailFilter(filter),
                    ));
                }
                body = body.child(filters);
                let visible: Vec<_> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| active_filter.matches(row))
                    .collect();
                let summary = if active_filter == GuardrailDecisionFilter::All {
                    format!("{} recorded events", rows.len())
                } else {
                    format!("{} of {} recorded events", visible.len(), rows.len())
                };
                body = body.child(summary);
                if rows.is_empty() {
                    body = body.child("No recorded guardrail decisions.");
                } else if visible.is_empty() {
                    body = body.child("No guardrail decisions match this filter.");
                }
                for (index, row) in visible {
                    let key = HistoryKey {
                        session: row.session.clone(),
                        request: row.request.clone(),
                        created: row.created,
                        unrecorded_index: row.request.is_none().then_some(index),
                    };
                    let open = self.companion.guardrail_details.contains(&key);
                    let mut card =
                        column()
                            .gap_1()
                            .child(title(&view::safe_text(&row.heading())))
                            .child(
                                [
                                    Some(row.decided_by_label().to_owned()),
                                    row.scope_line().map(|scope| view::safe_text(&scope)),
                                    Some(row.outcome.to_owned()),
                                ]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" \u{b7} "),
                            )
                            .child(row.created.map_or_else(
                                || "Time unrecorded".into(),
                                crate::usage::utc_timestamp,
                            ))
                            .child(self.companion_button(
                                format!("companion-guardrail-details-{index}"),
                                "Decision details",
                                Some(open),
                                Action::GuardrailDetails(key),
                            ));
                    if open {
                        card = card.child(guardrail_field(
                            "Rule",
                            &row.rules.join(", "),
                            "Rule unrecorded",
                        ));
                        for (label, value) in [
                            ("Session", &row.session),
                            ("Request", &row.request),
                            ("Authority", &row.authority),
                            ("Source message", &row.source_message),
                            ("Tool call", &row.tool_call),
                        ] {
                            card = card.child(guardrail_field(
                                label,
                                value.as_deref().unwrap_or_default(),
                                "Unrecorded",
                            ));
                        }
                        let confidence = row
                            .confidence
                            .map(|value| format!("{:.0}%", (value * 100.).round()));
                        card = card.child(guardrail_field(
                            "Confidence",
                            confidence.as_deref().unwrap_or_default(),
                            "Unrecorded",
                        ));
                        for (choice, evidence) in &row.grades {
                            let choice = choice.as_deref().unwrap_or("Choice unrecorded");
                            let evidence = evidence.as_deref().unwrap_or("Evidence unrecorded");
                            card = card.child(format!(
                                "{} · {}",
                                view::safe_text(choice),
                                view::safe_text(evidence)
                            ));
                        }
                    }
                    body = body.child(card);
                }
            }
        }
        body
    }
}

const NO_CACHE_COUNTS: &str = "This response did not include cache counts.";

fn ops_link(
    sender: &async_channel::Sender<super::Action>,
    id: &'static str,
    label: &'static str,
    target: shell::OpsNavTarget,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let sender = sender.clone();
    gpui_view::action_button_with_body(
        id.into(),
        div()
            .text_size(px(13.))
            .text_color(rgb(palette.current_ink))
            .child(label),
        label.into(),
        None,
        Rc::new(move || {
            let _ = sender.try_send(super::Action::OpsNav(target));
        }),
    )
    .debug_selector(move || id.into())
    .px_0()
    .min_h(px(26.))
    .hover(move |style| style.bg(rgb(palette.hover)))
}

fn footer_value(
    id: &'static str,
    label: &'static str,
    value: &str,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    column()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Group)
        .aria_label(format!("{label}: {value}"))
        .gap_0()
        .min_w_0()
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(palette.secondary_ink))
                .child(label),
        )
        .child(
            div()
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(palette.ink))
                .child(value.to_owned()),
        )
}

const CONTEXT_MORE: &str = "Context more";

const RUNNING_LINKS: [(&str, &str, shell::OpsNavTarget); 2] = [
    (
        "companion-running-team",
        "View team",
        shell::OpsNavTarget::Team,
    ),
    (
        "companion-running-projects",
        "View projects",
        shell::OpsNavTarget::Projects,
    ),
];

fn context_heading(label: &str, palette: presentation::ShellPalette) -> gpui::Stateful<Div> {
    div()
        .id(gpui::SharedString::from(format!("context-heading-{label}")))
        .role(Role::Heading)
        .aria_label(label.to_owned())
        .pb_1()
        .child(panels::caps_label(label, palette))
}

fn usage_rows(
    metric: Option<&crate::companion::Metric>,
    label: &str,
    connected: bool,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let mut body = column().id(format!("usage-rows-{label}")).gap_0().pb_2();
    let value = metric.and_then(|metric| metric.value.as_ref());
    let Some(section) = value else {
        if metric.is_some_and(|metric| metric.error.is_some()) {
            return body.child(
                status(
                    &format!("The latest {label} read failed. Refresh context to try again."),
                    true,
                )
                .text_color(rgb(palette.danger_ink)),
            );
        }
        return body.child(status(
            &if connected {
                format!("Reading {label}")
            } else {
                format!("Connect this machine to read {label}.")
            },
            false,
        ));
    };
    for (label, value) in section.pairs().unwrap_or_default() {
        body = body.child(context_metric(&label, &value, palette));
    }
    body
}

fn compaction_lines(
    jobs: Result<&[crate::companion::Compaction], &String>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let body = column()
        .id("companion-compaction-history")
        .role(Role::List)
        .aria_label("Compaction history")
        .gap_0()
        .pb_2();
    match jobs {
        Err(error) => body.child(
            status(&format!("Could not read compaction history: {error}"), true)
                .text_color(rgb(palette.danger_ink)),
        ),
        Ok([]) => body.child(status("No compactions.", false)),
        Ok(jobs) => body.children(jobs.iter().enumerate().map(|(index, job)| {
            div()
                .id(("companion-compaction", index))
                .role(Role::ListItem)
                .child(view::safe_text(&job.line()))
        })),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct V2Child {
    label: &'static str,
    tokens: Option<u64>,
    note: Option<String>,
}

impl V2Child {
    fn measured(label: &'static str, tokens: u64) -> Self {
        Self {
            label,
            tokens: Some(tokens),
            note: None,
        }
    }

    fn unmeasured(label: &'static str, note: impl Into<String>) -> Self {
        Self {
            label,
            tokens: None,
            note: Some(note.into()),
        }
    }
}

#[derive(Debug, Default)]
struct ContextSources {
    shell: u64,
    search: u64,
    other_tools: u64,
    recall: Option<u64>,
    goal: Option<(String, String)>,
}

impl ContextSources {
    fn read(chat: &crate::ui::Chat, goal: Option<(String, String)>) -> Self {
        let mut sources = Self {
            goal,
            ..Self::default()
        };
        if let Read::Ready(messages) = &chat.transcript {
            let summarized = match &chat.context_transcript {
                Read::Ready(context) => context.value.summarized.as_deref(),
                _ => None,
            };
            let boundary = messages
                .value
                .iter()
                .rposition(|message| Some(message.id.as_str()) == summarized)
                .map_or(0, |index| index + 1);
            for part in messages.value[boundary..]
                .iter()
                .flat_map(|message| &message.parts)
            {
                if let crate::ui::MessagePart::Tool {
                    name,
                    status,
                    content,
                    ..
                } = part
                {
                    sources.tool(name, status, content);
                }
            }
        }
        if let Some(history) = &chat.transcript_history
            && let Read::Ready(notices) = &history.notices
        {
            sources.recall = notices.iter().rev().find_map(|notice| match notice {
                crate::ui::TranscriptNotice::Recall(record)
                    if record["data"]["outcome"] == "injected" =>
                {
                    record["data"]["injectedTokens"]
                        .as_u64()
                        .filter(|tokens| *tokens > 0)
                }
                _ => None,
            });
        }
        sources
    }

    fn tool(&mut self, name: &str, status: &str, content: &[String]) {
        if !matches!(status, "completed" | "failed") {
            return;
        }
        let length = content
            .iter()
            .map(|text| text.encode_utf16().count() as u64)
            .sum::<u64>();
        if length == 0 {
            return;
        }
        let tokens = length.div_ceil(4);
        match name.to_lowercase().as_str() {
            "shell" | "bash" | "pty" | "terminal" | "exec" | "command" => self.shell += tokens,
            "grep" | "glob" | "websearch" | "webfetch" | "search" | "find" | "lsp" => {
                self.search += tokens
            }
            _ => self.other_tools += tokens,
        }
    }
}

fn apportion(total: u64, weights: [u64; 3]) -> [u64; 3] {
    let sum = weights
        .iter()
        .map(|weight| u128::from(*weight))
        .sum::<u128>();
    if sum == 0 {
        return [0; 3];
    }
    let exact = weights.map(|weight| u128::from(total) * u128::from(weight));
    let mut shares = exact.map(|value| (value / sum) as u64);
    let mut order = [0, 1, 2];
    order.sort_by_key(|index| (std::cmp::Reverse(exact[*index] % sum), *index));
    let remainder = total - shares.iter().sum::<u64>();
    for index in order.into_iter().take(remainder as usize) {
        shares[index] += 1;
    }
    shares
}

fn tool_children(tokens: u64, sources: &ContextSources) -> (Vec<V2Child>, Option<&'static str>) {
    if tokens == 0 {
        return (
            vec![
                V2Child::measured("Shell output", 0),
                V2Child::measured("Search results", 0),
            ],
            None,
        );
    }
    let weights = [sources.shell, sources.search, sources.other_tools];
    if weights == [0; 3] {
        const GAP: &str =
            "No loaded tool outputs in this window to apportion Shell output vs. Search results.";
        return (
            vec![
                V2Child::unmeasured("Shell output", "Not measured"),
                V2Child::unmeasured("Search results", "Not measured"),
            ],
            Some(GAP),
        );
    }
    let [shell, search, other] = apportion(tokens, weights);
    let mut children = vec![
        V2Child::measured("Shell output", shell),
        V2Child::measured("Search results", search),
    ];
    if sources.other_tools > 0 {
        children.push(V2Child::measured("File reads & other tools", other));
    }
    (
        children,
        Some("Apportioned from loaded tool outputs in this window."),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct V2Category {
    id: &'static str,
    label: &'static str,
    tokens: Option<u64>,
    gap_note: Option<&'static str>,
    children: Vec<V2Child>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CompactionDetail {
    turn_step: usize,
    before: Option<u64>,
    after: Option<u64>,
    delta: Option<i128>,
}

fn v2_context_categories(
    breakdown: &[(&'static str, u64)],
    sources: &ContextSources,
) -> (u64, Vec<V2Category>) {
    let pick = |name: &str| {
        breakdown
            .iter()
            .filter(|(label, _)| *label == name)
            .map(|(_, value)| *value)
            .sum::<u64>()
    };
    let system = pick("System");
    let tools = pick("Tools");
    let user = pick("User");
    let assistant = pick("Assistant");
    let reasoning = pick("Reasoning");
    let tool_calls = pick("Tool calls");
    let other = pick("Other");
    let conversation = user + assistant + reasoning;
    let instructions = system + tools;
    let total = conversation + tool_calls + other + instructions;
    let (tool_parts, tool_note) = tool_children(tool_calls, sources);
    let goal = sources.goal.as_ref().map(|(text, status)| {
        V2Child::unmeasured(
            "Session goal",
            format!(
                "{} \u{b7} {status}. Included in Workspace rules; not measured separately.",
                view::safe_text(text)
            ),
        )
    });
    let categories = vec![
        V2Category {
            id: "conversation",
            label: "Conversation",
            tokens: Some(conversation),
            gap_note: None,
            children: vec![
                V2Child::measured("Your messages", user),
                V2Child::measured("Assistant replies", assistant + reasoning),
            ],
        },
        V2Category {
            id: "tools",
            label: "Tool results",
            tokens: Some(tool_calls),
            gap_note: tool_note,
            children: tool_parts,
        },
        V2Category {
            id: "files",
            label: "Source files",
            tokens: Some(other),
            gap_note: Some(
                "Read tool output is counted in Tool results; this reflects non-text residual parts only.",
            ),
            children: vec![
                V2Child::unmeasured("Workspace files", "Not measured apart from Tool results"),
                V2Child::measured("Attached files", other),
            ],
        },
        V2Category {
            id: "memory",
            label: "Memory",
            tokens: None,
            gap_note: Some(
                "Backend diagnostics do not isolate Memory/Recall tokens from system and conversation.",
            ),
            children: vec![
                V2Child::unmeasured("Project notes", "Not measured"),
                match sources.recall {
                    Some(tokens) => V2Child {
                        label: "Retrieved references",
                        tokens: Some(tokens),
                        note: Some(
                            "Latest recall receipt; already counted elsewhere and not added again."
                                .into(),
                        ),
                    },
                    None => V2Child::unmeasured("Retrieved references", "Not measured"),
                },
            ],
        },
        V2Category {
            id: "instructions",
            label: "Instructions",
            tokens: Some(instructions),
            gap_note: None,
            children: [
                Some(V2Child::measured("Workspace rules", system)),
                Some(V2Child::measured("Tool definitions", tools)),
                goal,
            ]
            .into_iter()
            .flatten()
            .collect(),
        },
    ];
    (total, categories)
}

fn v2_empty_context_categories(gap_note: &'static str) -> Vec<V2Category> {
    let (_, categories) = v2_context_categories(&[], &ContextSources::default());
    categories
        .into_iter()
        .map(|category| V2Category {
            tokens: None,
            gap_note: Some(gap_note),
            children: category
                .children
                .into_iter()
                .map(|child| V2Child::unmeasured(child.label, "Not measured"))
                .collect(),
            ..category
        })
        .collect()
}

fn v2_breakdown_list(
    categories: Vec<V2Category>,
    expanded_category: Option<&'static str>,
    on_toggle_category: Rc<dyn Fn(&'static str)>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let peak = categories
        .iter()
        .filter_map(|cat| cat.tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    let mut list = column()
        .id("companion-v2-breakdown")
        .debug_selector(|| "companion-v2-breakdown".into())
        .role(Role::List)
        .aria_label("Context breakdown")
        .gap_0()
        .pb_2();
    for cat in categories {
        let expanded = expanded_category == Some(cat.id);
        let color = v2_category_color(cat.id, palette);
        let ratio = cat
            .tokens
            .map_or(0.0_f32, |tokens| (tokens as f32 / peak as f32).min(1.0));
        let on_toggle = on_toggle_category.clone();
        let cat_id = cat.id;
        let value_text = cat
            .tokens
            .map_or_else(|| "—".to_owned(), crate::usage::compact_tokens);
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .min_h(px(28.))
            .child(
                div()
                    .size(px(8.))
                    .rounded(px(3.))
                    .flex_none()
                    .bg(rgb(color)),
            )
            .child(div().w(px(96.)).flex_none().child(cat.label))
            .child(
                div()
                    .flex_1()
                    .h(px(5.))
                    .rounded(px(3.))
                    .bg(rgb(palette.hover))
                    .overflow_hidden()
                    .when(ratio > 0.0, |track| {
                        track.child(div().h_full().w(gpui::relative(ratio)).bg(rgb(color)))
                    }),
            )
            .child(
                shell::mono()
                    .text_size(px(12.))
                    .w(px(44.))
                    .text_right()
                    .child(value_text),
            )
            .child(if expanded { "⌄" } else { "›" });
        let button_id = format!("companion-v2-cat-{cat_id}");
        let detail_id = format!("companion-v2-cat-{cat_id}-detail");
        list = list.child(
            div()
                .id(format!("companion-v2-cat-item-{cat_id}"))
                .role(Role::ListItem)
                .flex()
                .flex_col()
                .gap_0()
                .child(
                    gpui_view::action_button_with_body(
                        button_id.clone(),
                        row,
                        format!("{} breakdown", cat.label),
                        None,
                        Rc::new(move || on_toggle(cat_id)),
                    )
                    .debug_selector(move || button_id.clone())
                    .w_full()
                    .px_0()
                    .aria_expanded(expanded)
                    .bg(rgb(if expanded {
                        palette.selected
                    } else {
                        palette.sheet
                    })),
                )
                .when(expanded, |item| {
                    let mut parts = column()
                        .id(gpui::SharedString::from(detail_id.clone()))
                        .debug_selector(move || detail_id.clone())
                        .gap_1()
                        .pl_4()
                        .pb_1();
                    if let Some(note) = cat.gap_note {
                        parts = parts.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(note),
                        );
                    }
                    for child in cat.children {
                        parts = parts.child(
                            div()
                                .flex()
                                .justify_between()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(child.label)
                                .child(shell::mono().child(child.tokens.map_or_else(
                                    || "not measured".to_owned(),
                                    crate::usage::compact_tokens,
                                ))),
                        );
                        if let Some(note) = child.note.filter(|note| note != "Not measured") {
                            parts = parts.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(note),
                            );
                        }
                    }
                    item.child(parts)
                }),
        );
    }
    list
}

fn empty_context_ring_row(
    detail: gpui::Stateful<Div>,
    retry: Option<AnyElement>,
    palette: presentation::ShellPalette,
) -> Div {
    let track = palette.subtle;
    let tick = palette.secondary_ink;
    let ring = div()
        .id("companion-context-ring-frame")
        .debug_selector(|| "companion-context-ring-frame".into())
        .role(Role::Image)
        .aria_label("Context window usage unavailable")
        .relative()
        .size(px(104.))
        .flex_none()
        .child(
            gpui::canvas(
                |bounds, _, _| gpui::point(bounds.origin.x + px(52.), bounds.origin.y + px(52.)),
                move |_, center, window, _| {
                    paint_context_ring_arc(center, 44., 8., 0., 1., track, window);
                    for index in 0..50 {
                        let start = f64::from(index) / 50.0;
                        paint_context_ring_arc(center, 34., 2.5, start, 0.004, tick, window);
                    }
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    shell::mono()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.tertiary_ink))
                        .child("—"),
                )
                .child(div().text_size(px(10.)).text_color(rgb(tick)).child("used")),
        );
    div()
        .flex()
        .items_center()
        .gap_3()
        .pb_2()
        .child(ring)
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("Context window"),
                )
                .child(
                    shell::mono()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child("— / —"),
                )
                .child(detail)
                .children(retry),
        )
}

fn context_history_grid(palette: presentation::ShellPalette) -> impl IntoElement {
    let color = palette.divider;
    gpui::canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            for y in [6.0_f32, 24.0_f32, 42.0_f32] {
                let mut x = 0.0_f32;
                let width = f32::from(bounds.size.width);
                while x < width {
                    let dash = 3.0_f32.min(width - x);
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(
                            gpui::point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                            gpui::size(px(dash), px(1.)),
                        ),
                        rgb(color),
                    ));
                    x += 7.0;
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn empty_context_history(palette: presentation::ShellPalette) -> gpui::Stateful<Div> {
    column()
        .id("companion-context-history-region")
        .gap_1()
        .child(
            div()
                .id("companion-context-history")
                .debug_selector(|| "companion-context-history".into())
                .role(Role::Image)
                .aria_label("Context history by completed step")
                .relative()
                .h(px(48.))
                .w_full()
                .child(context_history_grid(palette)),
        )
        .child(
            div().id("companion-context-empty-history-caption").child(
                status(
                    crate::companion::ContextReport::empty_history_caption(),
                    false,
                )
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink)),
            ),
        )
}

fn unreported_context_overview(
    detail: gpui::Stateful<Div>,
    retry: Option<AnyElement>,
    gap_note: &'static str,
    expanded_category: Option<&'static str>,
    on_toggle_category: Rc<dyn Fn(&'static str)>,
    palette: presentation::ShellPalette,
) -> Div {
    column()
        .gap_1()
        .child(empty_context_ring_row(detail, retry, palette))
        .child(context_heading("Window history", palette).pt_2())
        .child(empty_context_history(palette))
        .child(context_heading("Breakdown", palette).pt_2())
        .child(v2_breakdown_list(
            v2_empty_context_categories(gap_note),
            expanded_category,
            on_toggle_category,
            palette,
        ))
}

fn compaction_detail(
    history: &[crate::companion::ContextPoint],
    index: usize,
) -> Option<CompactionDetail> {
    let point = history.get(index)?;
    if !point.is_compaction() {
        return None;
    }
    let (before, after) = if let Some((input, retained)) = point.compaction_tokens {
        (Some(input), Some(retained))
    } else {
        let prior = index
            .checked_sub(1)
            .and_then(|i| history.get(i))
            .filter(|p| !p.is_compaction());
        let next = if point.used.is_some() {
            Some(point)
        } else {
            history.get(index + 1).filter(|p| p.marker.is_none())
        };
        match prior.zip(next) {
            Some((left, right)) if left.limit == right.limit => (left.used, right.used),
            _ => (None, None),
        }
    };
    let delta = before
        .zip(after)
        .map(|(b, a)| i128::from(a) - i128::from(b));
    Some(CompactionDetail {
        turn_step: point.step,
        before,
        after,
        delta,
    })
}

fn v2_category_color(id: &str, palette: presentation::ShellPalette) -> u32 {
    match id {
        "conversation" => palette.accent_graphic,
        "tools" => palette.note_graphic,
        "files" => palette.warning_graphic,
        "memory" => palette.info_graphic,
        _ => palette.danger_graphic,
    }
}

fn context_overview(
    report: &crate::companion::ContextReport,
    sources: &ContextSources,
    expanded_category: Option<&'static str>,
    selected_turn: Option<usize>,
    on_toggle_category: Rc<dyn Fn(&'static str)>,
    on_select_turn: Rc<dyn Fn(Option<usize>)>,
    palette: presentation::ShellPalette,
) -> Div {
    let mut body = column().gap_1().child(active_window(report, palette));
    if let Some(reason) = report.stale {
        body = body.child(
            status(
                &format!("Showing the last measured window. {reason}"),
                false,
            )
            .text_color(rgb(palette.warning_ink)),
        );
    }
    body = body
        .child(context_heading("Window history", palette).pt_2())
        .child(context_history_chart(
            report,
            selected_turn,
            on_select_turn,
            palette,
        ));
    body = body.child(context_heading("Breakdown", palette).pt_2());
    body = match (report.estimated_line(), report.stale) {
        (Some(line), _) => {
            let (_, v2_cats) = v2_context_categories(&report.breakdown, sources);
            body.child(shell::mono().text_size(px(12.)).child(line))
                .child(v2_breakdown_list(
                    v2_cats,
                    expanded_category,
                    on_toggle_category,
                    palette,
                ))
                .child(estimated_context_section(
                    report,
                    expanded_category,
                    palette,
                ))
        }
        (None, Some(_)) => {
            const NOTE: &str = "Categories are shown again after the next measured response.";
            body.child(status(NOTE, false)).child(v2_breakdown_list(
                v2_empty_context_categories(NOTE),
                expanded_category,
                on_toggle_category,
                palette,
            ))
        }
        (None, None) if report.breakdown.is_empty() => {
            const NOTE: &str = "This response did not include input categories.";
            body.child(status(NOTE, false)).child(v2_breakdown_list(
                v2_empty_context_categories(NOTE),
                expanded_category,
                on_toggle_category,
                palette,
            ))
        }
        (None, None) => {
            const NOTE: &str = "The latest response estimated no input tokens.";
            body.child(status("0 estimated input tokens", false))
                .child(v2_breakdown_list(
                    v2_empty_context_categories(NOTE),
                    expanded_category,
                    on_toggle_category,
                    palette,
                ))
        }
    };
    body
}

fn active_window(
    report: &crate::companion::ContextReport,
    palette: presentation::ShellPalette,
) -> Div {
    use crate::companion::ContextLevel;
    let Some((fraction, _, level)) = crate::companion::context_meter(report.used, report.limit)
    else {
        return empty_context_ring_row(
            status("This response did not include a context limit.", false)
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink)),
            None,
            palette,
        );
    };
    let [used, remaining, percent] = report.window_lines();
    let fill = match level {
        ContextLevel::Normal => palette.accent_graphic,
        ContextLevel::Warning => palette.warning_graphic,
        ContextLevel::Danger => palette.danger_graphic,
    };
    let track = palette.subtle;
    let ring = div()
        .id("companion-window-meter")
        .scene_probe("companion-window-meter")
        .debug_selector(|| "companion-window-meter".into())
        .role(Role::ProgressIndicator)
        .aria_label("Context window used")
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value(fraction * 100.)
        .aria_value(format!("{used} · {remaining} · {percent}"))
        .relative()
        .size(px(104.))
        .flex_none()
        .child(
            gpui::canvas(
                |bounds, _, _| gpui::point(bounds.origin.x + px(52.), bounds.origin.y + px(52.)),
                move |_, center, window, _| {
                    paint_context_ring_arc(center, 44., 8., 0., 1., track, window);
                    let share = fraction.clamp(0., 1.);
                    if share > 0. {
                        paint_context_ring_arc(center, 44., 8., 0., share, fill, window);
                    }
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    shell::mono()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(percent),
                ),
        );
    column()
        .gap_1()
        .pb_2()
        .child(
            div().flex().items_center().gap_3().child(ring).child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(shell::mono().text_size(px(12.)).child(used))
                    .child(shell::mono().text_size(px(12.)).child(remaining)),
            ),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(if report.estimated_window {
                    "Estimated from the latest response's token counts"
                } else {
                    "Measured by the provider for the latest response"
                }),
        )
}

fn context_trace(
    report: &crate::companion::ContextReport,
    selected: Option<usize>,
    palette: presentation::ShellPalette,
) -> impl IntoElement + use<> {
    let peak = report
        .history
        .iter()
        .flat_map(|point| [point.used, point.limit])
        .flatten()
        .max()
        .unwrap_or(report.limit)
        .max(1);
    let heights = report
        .history
        .iter()
        .map(|point| {
            point
                .used
                .map(|used| (used as f32 / peak as f32, point.is_compaction()))
        })
        .collect::<Vec<_>>();
    gpui::canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            let width = f32::from(bounds.size.width) / heights.len().max(1) as f32;
            let bottom = bounds.origin.y + bounds.size.height;
            let points = heights
                .iter()
                .enumerate()
                .map(|(index, sample)| {
                    sample.map(|(fraction, _)| {
                        gpui::point(
                            bounds.origin.x + px(width * (index as f32 + 0.5)),
                            bottom - px(5. + 38. * fraction),
                        )
                    })
                })
                .collect::<Vec<_>>();
            for segment in points.split(Option::is_none) {
                let [Some(first), .., Some(last)] = segment else {
                    continue;
                };
                let mut area = gpui::PathBuilder::fill();
                let mut line = gpui::PathBuilder::stroke(px(1.8));
                area.move_to(gpui::point(first.x, bottom));
                line.move_to(*first);
                area.line_to(*first);
                for point in segment[1..].iter().flatten() {
                    line.line_to(*point);
                    area.line_to(*point);
                }
                area.line_to(gpui::point(last.x, bottom));
                area.close();
                if let Ok(path) = area.build() {
                    window.paint_path(
                        path,
                        gpui::linear_gradient(
                            180.,
                            gpui::linear_color_stop(shell::alpha(palette.accent_graphic, 0.26), 0.),
                            gpui::linear_color_stop(shell::alpha(palette.accent_graphic, 0.), 1.),
                        ),
                    );
                }
                if let Ok(path) = line.build() {
                    window.paint_path(path, rgb(palette.accent_graphic));
                }
            }
            for (index, point) in points.iter().enumerate() {
                let Some(center) = point else { continue };
                let radius = if selected == Some(index) { 4. } else { 2. };
                let color = if heights[index].is_some_and(|(_, compacted)| compacted) {
                    palette.note_graphic
                } else {
                    palette.accent_graphic
                };
                window.paint_quad(gpui::quad(
                    gpui::Bounds::new(
                        gpui::point(center.x - px(radius), center.y - px(radius)),
                        gpui::size(px(radius * 2.), px(radius * 2.)),
                    ),
                    px(radius),
                    rgb(color),
                    px(1.),
                    rgb(palette.sheet),
                    gpui::BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn context_history_chart(
    report: &crate::companion::ContextReport,
    selected_turn: Option<usize>,
    on_select_turn: Rc<dyn Fn(Option<usize>)>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    const HEIGHT: f32 = 48.;
    let mut chart = div()
        .id("companion-context-history")
        .debug_selector(|| "companion-context-history".into())
        .scene_probe("companion-context-history")
        .role(Role::List)
        .aria_label("Context history by completed step")
        .relative()
        .flex()
        .items_end()
        .h(px(HEIGHT))
        .w_full()
        .overflow_hidden()
        .child(context_history_grid(palette));
    let first_compaction = report
        .history
        .iter()
        .enumerate()
        .find(|(_, point)| point.is_compaction())
        .map(|(index, _)| index);
    let history_len = report.history.len();
    let current_turn_index = selected_turn
        .filter(|index| *index < history_len)
        .or_else(|| history_len.checked_sub(1));
    chart = chart.child(context_trace(report, current_turn_index, palette));
    for (index, point) in report.history.iter().enumerate() {
        let detail = point.detail();
        let step = point.step;
        let select = on_select_turn.clone();
        let key_select = on_select_turn.clone();
        chart = chart.child(
            div()
                .id(format!("companion-context-point-{}", point.step))
                .debug_selector(move || format!("companion-context-point-{step}"))
                .role(Role::ListItem)
                .tab_index(0)
                .tab_stop(current_turn_index == Some(index))
                .focus_visible(move |style| style.border_1().border_color(rgb(palette.focus)))
                .aria_label(detail.clone())
                .tooltip(super::icons::hint(&detail, palette))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .when(point.is_compaction(), |slot| {
                    slot.items_center()
                        .child(div().w(px(1.)).h_full().bg(rgb(palette.note_graphic)))
                })
                .on_click(move |_, _, _| select(Some(index)))
                .on_key_down(move |event, _, cx| {
                    let next = match event.keystroke.key.as_str() {
                        "left" => current_turn_index.unwrap_or(index).saturating_sub(1),
                        "right" => (current_turn_index.unwrap_or(index) + 1)
                            .min(history_len.saturating_sub(1)),
                        "home" => 0,
                        "end" => history_len.saturating_sub(1),
                        _ => return,
                    };
                    key_select(Some(next));
                    cx.stop_propagation();
                }),
        );
    }
    let measured = report.history.iter().any(|point| point.used.is_some());
    let mut body = column().gap_1().child(if measured {
        chart
    } else {
        chart
            .role(Role::Image)
            .aria_label("Context history by completed step")
    });
    if let Some(compaction_index) = current_turn_index
        .filter(|index| report.history[*index].is_compaction())
        .or(first_compaction)
    {
        let detail = compaction_detail(&report.history, compaction_index);
        let jump_label = match &detail {
            Some(CompactionDetail {
                turn_step,
                delta: Some(delta),
                ..
            }) => {
                let sign = if *delta < 0 { "−" } else { "+" };
                format!(
                    "Compacted at turn {} · {sign}{}",
                    turn_step,
                    crate::usage::compact_tokens(delta.unsigned_abs() as u64)
                )
            }
            Some(CompactionDetail { turn_step, .. }) => {
                format!("Compacted at turn {turn_step}")
            }
            None => "Compacted".to_owned(),
        };
        let jump_select = on_select_turn.clone();
        let target = current_turn_index
            .and_then(|active| {
                report
                    .history
                    .iter()
                    .enumerate()
                    .skip(active + 1)
                    .find(|(_, point)| point.is_compaction())
                    .map(|(index, _)| index)
            })
            .or(first_compaction)
            .unwrap_or(compaction_index);
        body = body.child(
            gpui_view::action_button(
                "companion-compaction-jump".to_owned(),
                jump_label.clone(),
                jump_label,
                None,
                Rc::new(move || jump_select(Some(target))),
            )
            .px_2()
            .bg(rgb(palette.hover)),
        );
    }
    if let Some(point) = current_turn_index.and_then(|index| report.history.get(index)) {
        body = body.child(shell::mono().text_size(px(12.)).child(point.detail()));
    }
    if let Some(index) = current_turn_index
        && let Some(detail) = compaction_detail(&report.history, index)
    {
        let summary = match (detail.before, detail.after, detail.delta) {
            (Some(before), Some(after), Some(delta)) => {
                let sign = if delta < 0 { "−" } else { "+" };
                let source = if report.history[index].compaction_tokens.is_some() {
                    ""
                } else {
                    " · from adjacent turns"
                };
                format!(
                    "Compaction · {} → {} ({sign}{}){source}",
                    crate::usage::compact_tokens(before),
                    crate::usage::compact_tokens(after),
                    crate::usage::compact_tokens(delta.unsigned_abs() as u64),
                )
            }
            _ => "Compaction · token counts unavailable".to_owned(),
        };
        body = body.child(
            div()
                .id("companion-compaction-detail")
                .scene_probe("companion-compaction-detail")
                .role(Role::Status)
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(summary),
        );
    }
    if history_len > 1
        && let Some(active) = current_turn_index
    {
        let prev_select = on_select_turn.clone();
        let next_select = on_select_turn.clone();
        let prev_index = active.saturating_sub(1);
        let next_index = (active + 1).min(history_len - 1);
        body = body.child(
            div()
                .id("companion-context-turn-nav")
                .flex()
                .items_center()
                .gap_2()
                .child(
                    gpui_view::action_button(
                        "companion-context-turn-prev".to_owned(),
                        "Previous turn".to_owned(),
                        "Previous turn".to_owned(),
                        None,
                        Rc::new(move || prev_select(Some(prev_index))),
                    )
                    .px_2()
                    .bg(rgb(palette.hover)),
                )
                .child(
                    gpui_view::action_button(
                        "companion-context-turn-next".to_owned(),
                        "Next turn".to_owned(),
                        "Next turn".to_owned(),
                        None,
                        Rc::new(move || next_select(Some(next_index))),
                    )
                    .px_2()
                    .bg(rgb(palette.hover)),
                ),
        );
    }
    if let Some(caption) = report.history_caption() {
        body = body.child(status(&caption, false).text_size(px(12.)));
    }
    body.id("companion-context-history-region")
}

fn context_metric(label: &str, value: &str, palette: presentation::ShellPalette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_2()
        .min_w_0()
        .text_size(px(12.))
        .line_height(px(20.))
        .child(
            div()
                .text_color(rgb(palette.secondary_ink))
                .child(label.to_owned()),
        )
        .child(shell::mono().min_w_0().child(value.to_owned()))
}

fn context_tasks(
    tasks: &Result<Vec<crate::companion::Todo>, String>,
    palette: presentation::ShellPalette,
) -> Div {
    let heading = match tasks {
        Ok(tasks) => crate::companion::Todo::heading(tasks),
        Err(_) => "Session tasks".into(),
    };
    let mut body = column()
        .gap_0()
        .pt_3()
        .border_t_1()
        .border_color(rgb(palette.subtle))
        .child(context_heading(&heading, palette));
    let tasks = match tasks {
        Ok(tasks) => tasks,
        Err(error) => {
            return body.child(
                status(&format!("Could not read Session tasks: {error}"), true)
                    .text_color(rgb(palette.danger_ink))
                    .pb_2(),
            );
        }
    };
    if tasks.is_empty() {
        return body.child(status("No session tasks.", false).pb_2());
    }
    for task in tasks {
        let ink = match task.status.as_str() {
            "completed" => palette.success_ink,
            "in_progress" => palette.warning_ink,
            _ => palette.secondary_ink,
        };
        body = body.child(
            div()
                .flex()
                .min_w_0()
                .gap_2()
                .py_2()
                .border_t_1()
                .border_color(rgb(palette.subtle))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(rgb(ink))
                        .child(view::safe_text(&task.label())),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(view::safe_text(&task.content)),
                ),
        );
    }
    body
}

fn step_cache_rows(
    cache: Option<&crate::companion::StepCache>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let body = column()
        .gap_0()
        .pb_2()
        .id("companion-step-cache")
        .scene_probe("companion-cache")
        .role(Role::Region)
        .aria_label("Latest response cache");
    let Some(cache) = cache.filter(|cache| cache.read_reported || cache.write_reported) else {
        return body.child(status(NO_CACHE_COUNTS, false));
    };
    let tokens = |value| format!("{} tokens", crate::team::count(value));
    let reported = |flag: bool, value: u64| {
        if flag {
            tokens(value)
        } else {
            "not reported".to_owned()
        }
    };
    let rows = [
        (
            "Cache read",
            reported(cache.read_reported, cache.cache_read),
        ),
        (
            "Cache write",
            reported(cache.write_reported, cache.cache_write),
        ),
        (
            "Hit ratio",
            cache.hit_tenths.map_or_else(
                || "not reported".to_owned(),
                |tenths| format!("{}.{:01}%", tenths / 10, tenths % 10),
            ),
        ),
        ("Uncached input", tokens(cache.uncached_input)),
    ];
    body.children(
        rows.into_iter()
            .map(|(label, value)| context_metric(label, &value, palette)),
    )
}

fn guardrail_field(label: &str, value: &str, missing: &str) -> String {
    if value.is_empty() {
        format!("{label}: {missing}")
    } else {
        format!("{label}: {}", view::safe_text(value))
    }
}

fn estimated_context_section(
    report: &crate::companion::ContextReport,
    expanded_category: Option<&'static str>,
    palette: presentation::ShellPalette,
) -> Div {
    let dim_arc = |color: u32, track: u32| -> u32 {
        let blend = |shift: u32| -> u32 {
            let fg = (color >> shift) & 0xff;
            let bg = (track >> shift) & 0xff;
            ((fg * 36 + bg * 64) / 100) << shift
        };
        blend(16) | blend(8) | blend(0)
    };
    let group_for_label = |label: &str| match label {
        "User" | "Assistant" | "Reasoning" => "conversation",
        "Tool calls" => "tools",
        "Other" => "files",
        _ => "instructions",
    };
    let total = report.estimated_tokens().unwrap_or(1);
    let mut offset = 0.;
    let sweep = (report.used as f64 / report.limit.max(1) as f64).min(1.);
    let mut arcs = Vec::with_capacity(report.breakdown.len());
    let mut legend = column()
        .id("companion-context-category-table")
        .debug_selector(|| "companion-context-category-table".into())
        .role(Role::Table)
        .aria_label("Estimated input by category")
        .flex_1()
        .min_w(px(LEGEND_MIN))
        .gap_0()
        .scene_probe("companion-context-category-legend");
    for ((label, count), category) in report.breakdown.iter().zip(report.categories()) {
        let share = *count as f64 / total as f64 * sweep;
        let color = context_category_color(label, palette);
        if *count > 0 {
            let arc_color = match expanded_category {
                Some(active) if active != group_for_label(label) => dim_arc(color, palette.subtle),
                _ => color,
            };
            arcs.push((offset, share, arc_color));
            offset += share;
        }
        let selector = format!("companion-context-legend-{label}");
        legend = legend.child(
            div()
                .id(gpui::SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .role(Role::Row)
                .aria_label(format!(
                    "{} · {} tokens · {} of estimated input",
                    category.label, category.tokens, category.share
                ))
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .py_1()
                .border_b_1()
                .border_color(rgb(palette.subtle))
                .child(div().size(px(8.)).flex_none().bg(rgb(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .child(category.label),
                )
                .child(
                    shell::mono()
                        .flex_none()
                        .text_size(px(12.))
                        .text_right()
                        .w(px(56.))
                        .child(category.tokens),
                )
                .child(
                    shell::mono()
                        .flex_none()
                        .text_size(px(12.))
                        .text_right()
                        .w(px(48.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(category.share),
                ),
        );
    }
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_3()
        .pb_2()
        .child(context_category_ring(
            total,
            report.used,
            report.limit,
            palette.subtle,
            palette.secondary_ink,
            arcs,
        ))
        .child(legend)
}

const LEGEND_MIN: f32 = 192.;

fn context_category_color(label: &str, palette: presentation::ShellPalette) -> u32 {
    match label {
        "System" => palette.info_graphic,
        "Tools" => palette.tool_graphic,
        "User" => palette.accent_graphic,
        "Assistant" => palette.warning_graphic,
        "Reasoning" => palette.note_graphic,
        "Tool calls" => palette.danger_graphic,
        _ => palette.secondary_ink,
    }
}

fn context_category_ring(
    total: u128,
    used: u64,
    limit: u64,
    track: u32,
    tick: u32,
    arcs: Vec<(f64, f64, u32)>,
) -> impl IntoElement {
    let pct = if limit > 0 {
        ((used as f64 / limit as f64) * 100.0).round() as u64
    } else {
        0
    };
    div()
        .id("companion-context-category-chart")
        .debug_selector(|| "companion-context-category-chart".into())
        .role(Role::Image)
        .aria_label(format!(
            "Estimated input token categories, {total} estimated tokens"
        ))
        .relative()
        .size(px(104.))
        .flex_none()
        .scene_probe("companion-context-category-chart")
        .child(
            gpui::canvas(
                |bounds, _, _| gpui::point(bounds.origin.x + px(52.), bounds.origin.y + px(52.)),
                move |_, center, window, _| {
                    paint_context_ring_arc(center, 44., 8., 0., 1., track, window);
                    for index in 0..50 {
                        let start = f64::from(index) / 50.0;
                        paint_context_ring_arc(center, 34., 2.5, start, 0.004, tick, window);
                    }
                    for &(offset, share, color) in &arcs {
                        paint_context_ring_arc(center, 44., 8., offset, share, color, window);
                    }
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    shell::mono()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{pct}%")),
                )
                .child(div().text_size(px(10.)).text_color(rgb(tick)).child("used")),
        )
}

fn paint_context_ring_arc(
    center: gpui::Point<gpui::Pixels>,
    radius: f32,
    stroke: f32,
    start: f64,
    share: f64,
    color: u32,
    window: &mut Window,
) {
    let radii = gpui::point(px(radius), px(radius));
    let position = |turn: f64| {
        let angle = turn * std::f64::consts::TAU;
        gpui::point(
            center.x + px(radius * angle.sin() as f32),
            center.y - px(radius * angle.cos() as f32),
        )
    };
    let mut path = gpui::PathBuilder::stroke(px(stroke));
    let start_point = position(start);
    path.move_to(start_point);
    if share == 1. {
        path.arc_to(radii, px(0.), false, true, position(start + 0.5));
        path.arc_to(radii, px(0.), false, true, start_point);
    } else {
        path.arc_to(radii, px(0.), share > 0.5, true, position(start + share));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

struct Surface {
    context_scroll: ScrollHandle,
    usage_scroll: Option<ScrollHandle>,
    measure: Rc<dyn Fn(&str) -> f32>,
    selected: Tab,
    usage_mode: bool,
    running: bool,
    review_count: Option<usize>,
    narrow: bool,
    width: f32,
    tab_menu: bool,
    full: bool,
    palette: presentation::ShellPalette,
}

const TAB_GAP: f32 = 6.;
const TAB_GAP_WIDE: f32 = 20.;
const TAB_GAP_NARROW: f32 = 8.;
const TAB_MORE: f32 = 56.;
const TAB_INSET: f32 = 10.;
const TAB_CLOSE: f32 = 36.;

fn row_width(widths: &[f32], gap: f32) -> f32 {
    widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32
}

fn visible_tabs(tabs: &[(Tab, String, f32)], selected: Tab, room: f32, gap: f32) -> Vec<Tab> {
    let width = |shown: &[Tab]| {
        row_width(
            &tabs
                .iter()
                .filter(|(tab, _, _)| shown.contains(tab))
                .map(|(_, _, width)| *width)
                .collect::<Vec<_>>(),
            gap,
        )
    };
    let mut shown = vec![selected];
    for (tab, _, _) in tabs.iter().filter(|(tab, _, _)| *tab != selected) {
        let mut next = shown.clone();
        next.push(*tab);
        if width(&next) + gap + TAB_MORE <= room {
            shown = next;
        }
    }
    tabs.iter()
        .map(|(tab, _, _)| *tab)
        .filter(|tab| shown.contains(tab))
        .collect()
}

fn surface(
    focus: &FocusHandle,
    surface: Surface,
    content: Div,
    action: Rc<dyn Fn(Action)>,
) -> gpui::Stateful<Div> {
    let activity = !surface.usage_mode && matches!(surface.selected, Tab::Activity | Tab::Running);
    let (row_height, gap, text) = if surface.usage_mode {
        (32., TAB_GAP_NARROW, 11.)
    } else if surface.narrow {
        (40., TAB_GAP, 12.)
    } else {
        (40., TAB_GAP_WIDE, 14.)
    };
    let row_height = if activity { 41. } else { row_height };
    let mut first = div()
        .id("companion-tablist")
        .role(Role::TabList)
        .aria_label("Focus inspector")
        .flex()
        .gap(px(gap))
        .items_center()
        .min_w_0()
        .h(px(row_height))
        .flex_none();
    let labels = Tab::tabs(surface.running)
        .into_iter()
        .filter(|tab| {
            *tab != Tab::Review
                || surface.selected == Tab::Review
                || surface.review_count.is_some_and(|count| count > 0)
        })
        .map(|tab| {
            let label = if tab == Tab::Review {
                surface
                    .review_count
                    .map_or_else(|| "Review".to_owned(), |count| format!("Review {count}"))
            } else {
                tab.label().to_owned()
            };
            let width = ((surface.measure)(&label) * text / 12.).ceil();
            (tab, label, width)
        })
        .collect::<Vec<_>>();
    let room = surface.width - TAB_INSET - TAB_CLOSE;
    let widths = labels
        .iter()
        .map(|(_, _, width)| *width)
        .collect::<Vec<_>>();
    let overflow = !surface.full && row_width(&widths, gap) > room;
    let shown = if overflow {
        visible_tabs(&labels, surface.selected, room, gap)
    } else {
        labels.iter().map(|(tab, _, _)| *tab).collect()
    };
    let mut tabs = column()
        .gap_0()
        .scene_probe("companion-tabs")
        .debug_selector(|| "companion-tabs".into())
        .relative()
        .flex_none()
        .h(px(row_height))
        .bg(rgb(surface.palette.chrome))
        .min_w_0()
        .pl(px(TAB_INSET))
        .text_size(px(text))
        .border_b_1()
        .border_color(rgb(surface.palette.subtle));
    let palette = surface.palette;
    let tab_button = |tab: Tab, label: String, id: String| {
        let action = action.clone();
        let selected = !surface.usage_mode && tab == surface.selected;
        gpui_view::action_button_with_body(
            id.clone(),
            label.clone(),
            label,
            None,
            Rc::new(move || action(Action::Tab(tab))),
        )
        .debug_selector(|| id)
        .role(Role::Tab)
        .aria_selected(selected)
        .bg(rgb(palette.chrome))
        .flex()
        .flex_none()
        .h(px(row_height))
        .items_center()
        .whitespace_nowrap()
        .font_weight(if selected {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(rgb(if selected {
            palette.ink
        } else {
            palette.secondary_ink
        }))
        .when(!selected, |button| {
            button.hover(move |style| style.text_color(rgb(palette.ink)))
        })
    };
    let mut hidden = Vec::new();
    for (tab, label, width) in labels {
        let id = format!("companion-tab-{}", tab.label());
        if !shown.contains(&tab) {
            hidden.push((tab, label));
            continue;
        }
        let selected = !surface.usage_mode && tab == surface.selected;
        first = first.child(
            tab_button(tab, label, id)
                .w(px(width))
                .px_0()
                .py_0()
                .rounded_none()
                .border_b_2()
                .border_color(if selected {
                    rgb(palette.accent_graphic).into()
                } else {
                    gpui::transparent_black()
                })
                .focus_visible(move |style| {
                    style
                        .shadow(Vec::new())
                        .text_color(rgb(palette.ink))
                        .border_color(rgb(palette.focus))
                }),
        );
    }
    if !hidden.is_empty() {
        let toggle = action.clone();
        first = first.child(
            gpui_view::action_button(
                "companion-tab-more".into(),
                "More ▾".into(),
                format!("{} more tabs", hidden.len()),
                Some(surface.tab_menu),
                Rc::new(move || toggle(Action::TabMenu)),
            )
            .debug_selector(|| "companion-tab-more".into())
            .aria_expanded(surface.tab_menu)
            .bg(rgb(palette.chrome))
            .flex()
            .flex_none()
            .h(px(row_height))
            .items_center()
            .px_1()
            .text_color(rgb(palette.secondary_ink)),
        );
    }
    let menu = (surface.tab_menu && !hidden.is_empty()).then(|| {
        let mut menu = div()
            .id("companion-tab-menu")
            .debug_selector(|| "companion-tab-menu".into())
            .absolute()
            .top(px(row_height))
            .left(px(10.))
            .min_w(px(140.))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(8.))
            .occlude()
            .bg(rgb(palette.sheet))
            .shadow(shell::lifted(palette))
            .role(Role::Menu)
            .aria_label("More Companion tabs");
        for (tab, label) in hidden {
            menu = menu.child(
                tab_button(tab, label, format!("companion-tab-menu-{}", tab.label()))
                    .role(Role::MenuItem)
                    .bg(rgb(palette.sheet))
                    .px_2(),
            );
        }
        gpui::deferred(menu).with_priority(1)
    });
    tabs = tabs.child(first).children(menu);
    tabs = tabs.child(
        gpui_view::action_button(
            "companion-close".into(),
            "×".into(),
            "Close companion".into(),
            None,
            Rc::new(move || action(Action::Close)),
        )
        .debug_selector(|| "companion-close".into())
        .bg(rgb(palette.chrome))
        .flex()
        .flex_none()
        .absolute()
        .right_1()
        .top_0()
        .text_color(rgb(palette.secondary_ink))
        .w(px(32.))
        .h(px(row_height))
        .items_center()
        .justify_center()
        .p_0()
        .text_size(px(16.)),
    );
    let body = if surface.full {
        div()
            .id("companion-tab-content")
            .scene_probe("companion-tab-content")
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(motion::enter(content, "full-changes-in"))
            .into_any_element()
    } else {
        scroll_panel(
            "companion-tab-content",
            motion::enter(
                content
                    .min_w_0()
                    .when(
                        surface.usage_mode || surface.selected == Tab::Context,
                        |body| body.p_2(),
                    )
                    .when(
                        !surface.usage_mode
                            && !matches!(
                                surface.selected,
                                Tab::Activity | Tab::Running | Tab::Context
                            ),
                        |body| body.p_3(),
                    ),
                if surface.usage_mode {
                    "companion-in-usage".into()
                } else {
                    format!("companion-in-{}", surface.selected.label())
                },
            ),
        )
        .when_some(surface.usage_scroll.clone(), |panel, scroll| {
            panel.track_scroll(&scroll)
        })
        .when(
            !surface.usage_mode && surface.selected == Tab::Context,
            |panel| panel.track_scroll(&surface.context_scroll),
        )
        .into_any_element()
    };
    column()
        .id("session-companion")
        .when(activity, |panel| panel.gap_0())
        .scene_probe("companion")
        .role(Role::Group)
        .aria_label("Session companion")
        .capture_key_up(|event, window, _| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
            }
        })
        .track_focus(focus)
        .occlude()
        .min_h_0()
        .bg(rgb(surface.palette.sheet))
        .text_size(px(13.))
        .line_height(px(20.))
        .child(tabs)
        .child(body)
}

fn captured_change_rows(
    body: Div,
    groups: &[crate::captured_origin::Group],
    open_path: Option<&str>,
    sender: &Sender<super::Action>,
    display: PatchDisplay,
) -> Div {
    let row = |path: &str, patch: &str, counts| {
        compact_change_row(sender, open_path, display, path, patch, counts)
    };
    let row = &row;
    let rows = groups.iter().flat_map(|group| {
        let summary = group
            .files
            .is_empty()
            .then(|| row(&group.path, "", Some((group.additions, group.deletions))));
        let files = group.files.iter().map(move |file| {
            let patch = file.patch.as_deref();
            row(
                &file.path,
                patch.unwrap_or_default(),
                patch.map(crate::atelier::count_patch),
            )
        });
        summary.into_iter().chain(files)
    });
    body.children(
        rows.enumerate()
            .map(|(index, row)| row.id(("captured-row", index))),
    )
}

const ENTIRE_SESSION_LISTS: &str = "Lists edits by this Session and finished subagents. Some may be missing, such as from stopped or failed ones.";

fn compact_change_row(
    sender: &Sender<super::Action>,
    open_path: Option<&str>,
    display: PatchDisplay,
    path: &str,
    patch: &str,
    counts: Option<(u64, u64)>,
) -> Div {
    let palette = display.palette;
    let open = open_path == Some(path);
    let sender = sender.clone();
    let selection = (!open).then(|| path.to_owned());
    let mut name = view::safe_text(path);
    let mut line = div()
        .flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .flex_none()
                .text_color(rgb(palette.secondary_ink))
                .child(if open { "⌄" } else { "›" }),
        )
        .child(div().flex_1().min_w_0().child(name.clone()));
    if let Some((added, removed)) = counts {
        name.push_str(&format!(" · +{added} −{removed}"));
        line = line.child(
            shell::mono()
                .flex()
                .flex_wrap()
                .gap_1()
                .text_size(px(12.))
                .child(
                    div()
                        .text_color(rgb(palette.success_ink))
                        .child(format!("+{added}")),
                )
                .child(
                    div()
                        .text_color(rgb(palette.danger_ink))
                        .child(format!("−{removed}")),
                ),
        );
    }
    let button = gpui_view::action_button_with_body(
        format!("companion-file-{path}"),
        line,
        name,
        None,
        Rc::new(move || {
            let _ = sender.try_send(super::Action::Companion(Action::File(selection.clone())));
        }),
    )
    .bg(rgb(palette.sheet))
    .aria_expanded(open)
    .min_w_0()
    .px_0()
    .py_2()
    .rounded_none()
    .hover(move |style| crate::gpui_host::shell::raise(style, palette));
    column()
        .gap_0()
        .border_t_1()
        .border_color(rgb(palette.subtle))
        .child(button)
        .when(open, |body| {
            body.child(display_patch(path, patch, display).scene_probe("reading-patch"))
        })
}

fn full_patch_region(
    scroll: &ScrollHandle,
    groups: impl IntoIterator<Item = Div>,
) -> gpui::Stateful<Div> {
    div()
        .id("captured-diff-patches")
        .scene_probe("captured-diff-patches")
        .role(Role::Region)
        .aria_label("File patches")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .children(groups.into_iter().map(|group| group.flex_none()))
}

fn changes_display_controls(
    prefs: presentation::DiffPreferences,
    full: bool,
    submit: Rc<dyn Fn(PresentationChange)>,
) -> impl IntoElement {
    let mut controls = div()
        .id("captured-diff-display")
        .role(Role::Group)
        .aria_label("Diff display controls")
        .flex()
        .flex_wrap()
        .when(!full, |row| {
            row.w_full()
                .flex_col()
                .gap_0()
                .bg(rgb(gpui_view::frame_palette().recess))
        })
        .gap_1();
    for (id, label, selected, next) in [
        (
            "captured-diff-wrap",
            "Wrap diff lines",
            prefs.wrap,
            presentation::DiffPreferences {
                wrap: !prefs.wrap,
                ..prefs
            },
        ),
        (
            "captured-diff-tree",
            "Show file tree",
            prefs.tree,
            presentation::DiffPreferences {
                tree: !prefs.tree,
                ..prefs
            },
        ),
        (
            "captured-diff-single",
            "Show selected file only",
            prefs.single,
            presentation::DiffPreferences {
                single: !prefs.single,
                ..prefs
            },
        ),
    ]
    .into_iter()
    .filter(|_| full)
    {
        let submit = submit.clone();
        controls = controls.child(gpui_view::action_button(
            id.into(),
            label.into(),
            label.into(),
            Some(selected),
            Rc::new(move || submit(PresentationChange::Diff(next))),
        ));
    }
    let mut view_mode = div()
        .id("captured-diff-view")
        .role(Role::RadioGroup)
        .aria_label("Diff view")
        .when(!full, |row| row.flex_col().w_full())
        .flex()
        .flex_wrap()
        .gap_1();
    use presentation::DiffView::{Auto, Split, Unified};
    for (id, label, view) in [
        ("captured-diff-auto", "Automatic", Auto),
        ("captured-diff-split", "Split", Split),
        ("captured-diff-unified", "Unified", Unified),
    ] {
        let submit = submit.clone();
        view_mode = view_mode.child(
            gpui_view::action_button(
                id.into(),
                label.into(),
                label.into(),
                Some(prefs.view == view),
                Rc::new(move || {
                    submit(PresentationChange::Diff(presentation::DiffPreferences {
                        view,
                        ..prefs
                    }))
                }),
            )
            .role(Role::RadioButton)
            .when(!full, |option| {
                option
                    .min_h(px(32.))
                    .rounded_none()
                    .border_t_1()
                    .border_color(rgb(gpui_view::frame_palette().subtle))
                    .when(prefs.view == view, |row| {
                        row.bg(rgb(gpui_view::frame_palette().selected))
                    })
            }),
        );
    }
    controls.child(view_mode)
}

pub(super) fn reading_patch(
    path: &str,
    patch: &str,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let display = PatchDisplay {
        view: presentation::DiffView::Unified,
        wrap: true,
        available: 0.,
        palette,
    };
    if let Some(parsed) = patch::parse(patch) {
        return formatted_patch(path, patch, display, parsed);
    }
    if patch.is_empty() {
        return captured_patch(path, "No text patch is available for this file.", true);
    }
    let safe = view::safe_text(patch);
    column()
        .id(format!("reading-partial-{path}"))
        .gap_0()
        .font_family(crate::fonts::MONO_FAMILY)
        .text_size(px(12.))
        .children(
            safe.lines()
                .filter(|line| {
                    !line.starts_with("diff --git ")
                        && !line.starts_with("index ")
                        && !line.starts_with("+++ ")
                        && !line.starts_with("--- ")
                })
                .map(|line| partial_line(line, palette)),
        )
}

pub(super) fn partial_line(line: &str, palette: presentation::ShellPalette) -> Div {
    let kind = match line.as_bytes().first() {
        Some(b'+') if !line.starts_with("+++ ") => Kind::Added,
        Some(b'-') if !line.starts_with("--- ") => Kind::Removed,
        _ => Kind::Context,
    };
    diff_well(div(), kind, palette)
        .w_full()
        .px_1()
        .text_color(rgb(diff_color(kind, palette)))
        .child(line.to_owned())
}

fn display_patch(path: &str, input: &str, display: PatchDisplay) -> gpui::Stateful<Div> {
    let Some(patch) = patch::parse(input) else {
        let fallback = if input.is_empty() {
            "No text patch is available for this file."
        } else {
            input
        };
        return captured_patch(path, fallback, display.wrap);
    };
    formatted_patch(path, input, display, patch)
}

fn formatted_patch(
    path: &str,
    input: &str,
    display: PatchDisplay,
    patch: patch::Patch<'_>,
) -> gpui::Stateful<Div> {
    let split = display.view.uses_split(display.available);
    let label = if split { "Split diff" } else { "Unified diff" };
    let rows = if split { patch.split } else { patch.unified };
    let mut body = column()
        .gap_0()
        .font_family(crate::fonts::MONO_FAMILY)
        .text_size(px(12.))
        .scene_probe(if split {
            "captured-split"
        } else {
            "captured-unified"
        });
    body = body.child(diff_heading(split, true, display.palette));
    if !display.wrap {
        let longest = input
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or_default();
        let width = longest as f32 * 12. + 112.;
        body =
            body.whitespace_nowrap()
                .flex_none()
                .min_w(px(if split { width * 2. } else { width }));
    }
    for row in rows {
        body = body.child(diff_row(row, split, true, display.palette));
    }
    let body = crate::gpui_view::named(body, Role::Label, input.to_owned());
    div()
        .id(format!("captured-patch-{path}"))
        .role(Role::Region)
        .aria_label(format!("{label} · {}", view::safe_text(path)))
        .min_w_0()
        .w_full()
        .when(!display.wrap, |region| region.flex().overflow_x_scroll())
        .child(body)
}

pub(super) fn diff_heading(split: bool, numbers: bool, palette: presentation::ShellPalette) -> Div {
    let heading = if split {
        div()
            .flex()
            .w_full()
            .child(
                diff_half()
                    .debug_selector(|| "captured-diff-original".into())
                    .child("Original"),
            )
            .child(
                diff_half()
                    .debug_selector(|| "captured-diff-modified".into())
                    .child("Modified"),
            )
    } else {
        div()
            .flex()
            .w_full()
            .when(numbers, |row| {
                row.child(diff_number("Before".into()))
                    .child(diff_number("After".into()))
            })
            .child("Code")
    };
    heading
        .bg(rgb(palette.chrome))
        .text_color(rgb(palette.secondary_ink))
        .border_b_1()
        .border_color(rgb(palette.divider))
}

pub(super) fn diff_row(
    row: Row<'_>,
    split: bool,
    numbers: bool,
    palette: presentation::ShellPalette,
) -> Div {
    match row {
        Row::Hunk(text) => div()
            .bg(rgb(palette.current))
            .text_color(rgb(palette.current_ink))
            .child(view::safe_text(text)),
        Row::Line { old, new } if split => div()
            .flex()
            .w_full()
            .child(diff_half().child(diff_cell(old, numbers, palette)))
            .child(diff_half().child(diff_cell(new, numbers, palette))),
        Row::Line { old, new } => {
            let cell = old.or(new).expect("parsed patch line has a side");
            let prefix = match cell.kind {
                Kind::Context => ' ',
                Kind::Added => '+',
                Kind::Removed => '−',
            };
            diff_well(div(), cell.kind, palette)
                .flex()
                .w_full()
                .when(numbers, |line| {
                    line.child(diff_line_number(old))
                        .child(diff_line_number(new))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_color(rgb(diff_color(cell.kind, palette)))
                        .child(format!("{prefix}{}", view::safe_text(cell.text))),
                )
        }
    }
}

fn diff_half() -> Div {
    div().flex().flex_1().min_w_0().px_1()
}

fn diff_number(text: String) -> Div {
    div().w(px(56.)).flex_none().px_1().child(text)
}

fn diff_line_number(cell: Option<Cell<'_>>) -> Div {
    diff_number(
        cell.map(|value| value.number.to_string())
            .unwrap_or_default(),
    )
}

fn diff_cell(cell: Option<Cell<'_>>, numbers: bool, palette: presentation::ShellPalette) -> Div {
    let mut body = div().flex().w_full().min_w_0();
    if let Some(cell) = cell {
        body = diff_well(body, cell.kind, palette)
            .when(numbers, |line| line.child(diff_line_number(Some(cell))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(diff_color(cell.kind, palette)))
                    .child(view::safe_text(cell.text)),
            );
    }
    body
}

fn diff_well(row: Div, kind: Kind, palette: presentation::ShellPalette) -> Div {
    match kind {
        Kind::Context => row.bg(rgb(palette.recess)),
        Kind::Added => row
            .bg(rgb(palette.success_tonal))
            .scene_probe("reading-diff-added"),
        Kind::Removed => row
            .bg(rgb(palette.danger_tonal))
            .scene_probe("reading-diff-removed"),
    }
}

fn diff_color(kind: Kind, palette: presentation::ShellPalette) -> u32 {
    match kind {
        Kind::Context => palette.ink,
        Kind::Added => palette.success_ink,
        Kind::Removed => palette.danger_ink,
    }
}

fn captured_patch(path: &str, patch: &str, wrap: bool) -> gpui::Stateful<Div> {
    let patch = view::safe_text(patch);
    div()
        .debug_selector(|| format!("captured-patch-{path}"))
        .id(format!("captured-patch-{path}"))
        .w_full()
        .min_w_0()
        .font_family(crate::fonts::MONO_FAMILY)
        .when(!wrap, |region| region.flex().overflow_x_scroll())
        .child(
            div()
                .debug_selector(|| format!("captured-patch-text-{path}"))
                .min_w_0()
                .when(!wrap, |text| text.flex_none().whitespace_nowrap())
                .child(patch),
        )
}

fn reread_after_reconnect(owed: &mut bool, online: bool, failed: bool) -> bool {
    if !online {
        *owed = true;
        return false;
    }
    failed && std::mem::take(owed)
}

#[track_caller]
pub(super) fn status(value: &str, error: bool) -> gpui::Stateful<Div> {
    let text = view::safe_text(value);
    div()
        .id(gpui::ElementId::NamedChild(
            std::sync::Arc::new(gpui::ElementId::CodeLocation(
                *std::panic::Location::caller(),
            )),
            text.clone().into(),
        ))
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .child(text)
}

fn snapshot_value(value: &DisplayValue) -> Div {
    match value {
        DisplayValue::Fields(fields) if !fields.is_empty() => {
            let mut rows = column().min_w_0().gap_1();
            for (key, value) in fields {
                rows = rows.child(
                    column()
                        .min_w_0()
                        .child(view::safe_text(key))
                        .child(snapshot_value(value).pl_2()),
                );
            }
            rows
        }
        DisplayValue::List(list) if !list.is_empty() => {
            let mut rows = column().min_w_0().gap_2();
            for value in list {
                rows = rows.child(snapshot_value(value));
            }
            rows
        }
        DisplayValue::Empty => column().child("No value recorded."),
        DisplayValue::Fields(_) | DisplayValue::List(_) => column().child("No records."),
        value => column().min_w_0().child(view::display(value)),
    }
}

fn apply_context_screen(
    selected_source: &mut Option<String>,
    expanded_category: &mut Option<&'static str>,
    selected_turn: &mut Option<usize>,
    id: usize,
    first_child: Option<String>,
    first_compaction: Option<usize>,
) {
    match id {
        14 => {
            *selected_source = None;
            *expanded_category = None;
            *selected_turn = None;
        }
        15 => {
            *selected_source = None;
            *expanded_category = Some("tools");
            *selected_turn = None;
        }
        40 => {
            *selected_source = first_child;
            *expanded_category = None;
            *selected_turn = None;
        }
        41 => {
            *selected_source = None;
            *expanded_category = None;
            *selected_turn = first_compaction;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_file_changed_in_two_turns_keeps_two_captured_rows_apart(cx: &mut gpui::TestAppContext) {
        struct Fixture(Sender<super::super::Action>);

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::gpui_view::node_log::take();
                let groups = ["turn-1", "turn-2"].map(|message| crate::captured_origin::Group {
                    message: message.into(),
                    path: "src/lib.rs".into(),
                    status: "modified".into(),
                    additions: 1,
                    deletions: 0,
                    files: vec![crate::captured_origin::File {
                        path: "src/lib.rs".into(),
                        patch: None,
                    }],
                });
                let display = PatchDisplay {
                    view: presentation::DiffView::Unified,
                    wrap: true,
                    available: 600.,
                    palette: presentation::shell_palette("dark", true),
                };
                captured_change_rows(div(), &groups, None, &self.0, display)
            }
        }

        let (sender, _actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        cx.run_until_parked();
        let nodes = crate::gpui_view::node_log::take();
        let shared = nodes
            .iter()
            .filter(|node| node.contains("companion-file-src/lib.rs"))
            .count();
        assert_eq!(shared, 2, "{nodes:?}");
        let distinct: std::collections::HashSet<_> = nodes.iter().collect();
        assert_eq!(distinct.len(), nodes.len(), "{nodes:?}");
    }

    #[test]
    fn a_failed_child_read_is_read_again_once_after_the_machine_reconnects() {
        let mut owed = false;
        assert!(!reread_after_reconnect(&mut owed, true, true));
        assert!(!reread_after_reconnect(&mut owed, false, true));
        assert!(!reread_after_reconnect(&mut owed, true, false));
        assert!(reread_after_reconnect(&mut owed, true, true));
        assert!(!reread_after_reconnect(&mut owed, true, true));
    }

    #[test]
    fn a_companion_without_a_session_exposes_its_empty_state_to_accessibility() {
        assert_eq!(
            empty_state("Activity is available after a Session starts.")
                .into_element()
                .a11y_role(),
            Some(gpui::Role::Status)
        );
    }

    #[test]
    fn two_status_lines_of_one_panel_are_separate_accessibility_nodes() {
        let children = status("No child tasks in this Session.", false);
        let tasks = status("No session tasks.", false);
        assert_ne!(gpui::Element::id(&children), gpui::Element::id(&tasks));
    }

    #[test]
    fn one_status_line_per_failed_section_is_a_separate_accessibility_node() {
        let [context, spend] = ["Context failed · offline", "Spend failed · offline"]
            .map(|failure| gpui::Element::id(&status(failure, true)));
        assert_ne!(context, spend);
    }

    #[test]
    fn a_waiting_question_shows_its_own_text_on_one_line_and_other_items_keep_their_title() {
        use ui::{DisplayValue, FieldKind, FormField, RequestKind};
        let form = |description: Option<&str>, purpose: DisplayValue| ui::PendingRequest {
            id: "frm_1".into(),
            owner_session_id: "ses_a".into(),
            title: "Questions".into(),
            details: purpose,
            kind: RequestKind::Form(vec![FormField {
                key: "q0".into(),
                title: "Release".into(),
                description: description.map(str::to_owned),
                required: false,
                when: Vec::new(),
                kind: FieldKind::Text,
            }]),
            created: None,
        };
        let question = || {
            DisplayValue::Fields(
                [("kind".into(), DisplayValue::Text("question".into()))]
                    .into_iter()
                    .collect(),
            )
        };
        assert_eq!(
            waiting_title(&form(Some("Ship the release\n  today?"), question())),
            ("Ship the release today?".into(), true)
        );
        assert_eq!(
            waiting_title(&form(None, question())),
            ("Questions".into(), false)
        );
        assert_eq!(
            waiting_title(&form(Some("Ship today?"), DisplayValue::Empty)),
            ("Questions".into(), false)
        );
    }

    #[test]
    fn review_waiting_age_uses_the_request_clock_without_inventing_missing_times() {
        assert_eq!(review_waiting(Some(1_000), 135_000), "Waiting · 2m 14s");
        assert_eq!(review_waiting(None, 135_000), "Waiting");
        assert_eq!(review_waiting(Some(135_001), 135_000), "Waiting");
    }

    #[gpui::test]
    fn captured_diff_controls_keep_other_preferences_and_accept_keyboard_and_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Controls {
            prefs: presentation::DiffPreferences,
            changes: Rc<RefCell<Vec<PresentationChange>>>,
        }

        impl Render for Controls {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let changes = self.changes.clone();
                changes_display_controls(
                    self.prefs,
                    true,
                    Rc::new(move |change| changes.borrow_mut().push(change)),
                )
            }
        }

        let prefs = presentation::DiffPreferences {
            view: presentation::DiffView::Split,
            single: false,
            ..Default::default()
        };
        let changes = Rc::new(RefCell::new(Vec::new()));
        let observed = changes.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Controls {
            prefs,
            changes: observed,
        });
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        let tree = cx.debug_bounds("captured-diff-tree").unwrap();
        cx.simulate_click(tree.center(), Default::default());
        let single = cx.debug_bounds("captured-diff-single").unwrap();
        cx.simulate_click(single.center(), Default::default());
        let unified = cx.debug_bounds("captured-diff-unified").unwrap();
        cx.simulate_click(unified.center(), Default::default());
        assert_eq!(
            &*changes.borrow(),
            &[
                PresentationChange::Diff(presentation::DiffPreferences {
                    wrap: false,
                    ..prefs
                }),
                PresentationChange::Diff(presentation::DiffPreferences {
                    tree: false,
                    ..prefs
                }),
                PresentationChange::Diff(presentation::DiffPreferences {
                    single: true,
                    ..prefs
                }),
                PresentationChange::Diff(presentation::DiffPreferences {
                    view: presentation::DiffView::Unified,
                    ..prefs
                }),
            ]
        );
    }

    #[gpui::test]
    fn full_changes_scrolls_the_patch_to_top_with_the_file_pane_in_place(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Changes(ScrollHandle);

        impl Render for Changes {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .child(
                        div()
                            .debug_selector(|| "fixture-files-pane".into())
                            .w(px(220.))
                            .flex_none(),
                    )
                    .child(full_patch_region(
                        &self.0,
                        ["a.ts", "b.ts", "c.ts"].map(|path| {
                            div()
                                .debug_selector(move || format!("fixture-patch-{path}"))
                                .h(px(400.))
                                .child(path)
                        }),
                    ))
            }
        }

        let scroll = ScrollHandle::new();
        let handle = scroll.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Changes(handle));
        cx.simulate_resize(size(px(680.), px(240.)));
        let files = cx.debug_bounds("fixture-files-pane").unwrap();
        cx.update(|window, _| {
            scroll.scroll_to_top_of_item(1);
            window.refresh();
        });
        cx.run_until_parked();
        let selected = cx.debug_bounds("fixture-patch-b.ts").unwrap();
        assert_eq!(selected.top(), scroll.bounds().top());
        assert_eq!(cx.debug_bounds("fixture-files-pane"), Some(files));
    }

    #[gpui::test]
    fn automatic_captured_patch_reflows_to_split_columns_at_the_reference_width(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Diff;

        impl Render for Diff {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                display_patch(
                    "a.ts",
                    "@@ -1 +1 @@\n-before\n+after\n",
                    PatchDisplay {
                        view: presentation::DiffView::Auto,
                        wrap: true,
                        available: f32::from(window.viewport_size().width),
                        palette: presentation::shell_palette("dark", true),
                    },
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Diff);
        cx.simulate_resize(size(px(767.), px(360.)));
        assert!(cx.debug_bounds("captured-diff-original").is_none());
        cx.simulate_resize(size(px(768.), px(360.)));
        let old = cx.debug_bounds("captured-diff-original").unwrap();
        let new = cx.debug_bounds("captured-diff-modified").unwrap();
        assert_eq!(old.top(), new.top());
        assert!(old.right() <= new.left());
        assert_eq!(old.size.width, new.size.width);
    }

    #[gpui::test]
    fn unwrapped_captured_diff_keeps_its_width_inside_the_reading_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Patch;

        impl Render for Patch {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let patch = "+ added words ".repeat(30);
                column()
                    .w(px(200.))
                    .child(captured_patch("wrapped", &patch, true))
                    .child(captured_patch("unwrapped", &patch, false))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Patch);
        let wrapped = cx.debug_bounds("captured-patch-wrapped").unwrap();
        let unwrapped = cx.debug_bounds("captured-patch-unwrapped").unwrap();
        let wrapped_text = cx.debug_bounds("captured-patch-text-wrapped").unwrap();
        let unwrapped_text = cx.debug_bounds("captured-patch-text-unwrapped").unwrap();
        assert_eq!(wrapped.size.width, px(200.));
        assert_eq!(unwrapped.size.width, wrapped.size.width);
        assert!(unwrapped_text.size.width > unwrapped.size.width);
        assert!(wrapped_text.size.height > unwrapped_text.size.height);
    }

    #[gpui::test]
    fn narrow_companion_tabs_reflow_into_an_overflow_menu_that_keeps_the_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TestPane {
            menu: bool,
            seen: Rc<RefCell<Vec<Action>>>,
        }
        impl Render for TestPane {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div().size_full().child(
                    surface(
                        &cx.focus_handle(),
                        Surface {
                            context_scroll: ScrollHandle::new(),
                            usage_scroll: None,
                            measure: Rc::new(|label: &str| label.chars().count() as f32 * 7.),
                            selected: Tab::Context,
                            usage_mode: false,
                            running: true,
                            review_count: Some(123),
                            narrow: true,
                            width: 200.,
                            tab_menu: self.menu,
                            full: false,
                            palette: presentation::shell_palette("system", false),
                        },
                        column(),
                        Rc::new(move |action| seen.borrow_mut().push(action)),
                    )
                    .w(px(200.)),
                )
            }
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let trace = seen.clone();
        let (pane, cx) = cx.add_window_view(move |_, _| TestPane {
            menu: false,
            seen: trace,
        });
        let close = cx.debug_bounds("companion-close").unwrap();
        let header = cx.debug_bounds("companion-tabs").unwrap();
        for selector in [
            "companion-tab-Activity",
            "companion-tab-Review",
            "companion-tab-Running",
            "companion-tab-Changes",
            "companion-tab-Context",
        ] {
            if let Some(bounds) = cx.debug_bounds(selector) {
                assert!(
                    bounds.right() <= close.left() && bounds.left() >= header.left(),
                    "{selector} collides at {bounds:?} with close {close:?}"
                );
            }
        }
        assert!(
            cx.debug_bounds("companion-tab-Context").is_some(),
            "selected tab stays visible"
        );
        let more = cx
            .debug_bounds("companion-tab-more")
            .expect("hidden tabs move to an overflow menu");
        assert!(more.right() <= close.left());
        cx.simulate_click(more.center(), Default::default());
        assert!(matches!(seen.borrow().last(), Some(Action::TabMenu)));
        assert!(cx.debug_bounds("companion-tab-menu").is_none());
        cx.update(|_, cx| {
            pane.update(cx, |pane, cx| {
                pane.menu = true;
                cx.notify();
            })
        });
        let menu = cx
            .debug_bounds("companion-tab-menu")
            .expect("open overflow menu");
        let hidden = [
            (
                Tab::Activity,
                "companion-tab-Activity",
                "companion-tab-menu-Activity",
            ),
            (
                Tab::Review,
                "companion-tab-Review",
                "companion-tab-menu-Review",
            ),
            (
                Tab::Running,
                "companion-tab-Running",
                "companion-tab-menu-Running",
            ),
            (
                Tab::Changes,
                "companion-tab-Changes",
                "companion-tab-menu-Changes",
            ),
        ]
        .into_iter()
        .filter(|(_, tab, _)| cx.debug_bounds(tab).is_none())
        .collect::<Vec<_>>();
        assert!(!hidden.is_empty());
        for (tab, _, entry) in hidden {
            let item = cx
                .debug_bounds(entry)
                .expect("every hidden tab is in the menu");
            assert!(item.left() >= menu.left() && item.right() <= menu.right());
            cx.simulate_click(item.center(), Default::default());
            assert!(matches!(seen.borrow().last(), Some(Action::Tab(chosen)) if *chosen == tab));
        }
    }

    #[gpui::test]
    fn companion_tabs_and_close_are_keyboard_reachable_with_or_without_running_work(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TestPane {
            panel: Panel,
            running: bool,
            seen: Rc<RefCell<Vec<Option<Tab>>>>,
        }
        impl Render for TestPane {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div()
                    .size_full()
                    .child(div().id("opener").track_focus(&self.panel.toggle))
                    .child(
                        surface(
                            &self.panel.focus,
                            Surface {
                                context_scroll: ScrollHandle::new(),
                                usage_scroll: None,
                                measure: Rc::new(|label: &str| match label {
                                    "Activity" => 46.1,
                                    "Review 2" => 53.3,
                                    "Running" => 47.7,
                                    "Changes" => 51.3,
                                    "Context" => 48.1,
                                    other => panic!("unmeasured tab {other}"),
                                }),
                                selected: Tab::Context,
                                usage_mode: false,
                                running: self.running,
                                review_count: Some(2),
                                narrow: true,
                                width: 320.,
                                tab_menu: false,
                                full: false,
                                palette: presentation::shell_palette("system", false),
                            },
                            column(),
                            Rc::new(move |action| {
                                seen.borrow_mut().push(match action {
                                    Action::Tab(tab) => Some(tab),
                                    Action::Close => None,
                                    _ => panic!("unexpected Companion action"),
                                });
                            }),
                        )
                        .w(px(320.)),
                    )
            }
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let trace = seen.clone();
        let (pane, cx) = cx.add_window_view(move |window, cx| TestPane {
            panel: Panel::new(&presentation::Presentation::default(), window, cx),
            running: false,
            seen: trace,
        });
        for (running, expected) in [
            (
                false,
                vec![
                    Some(Tab::Activity),
                    Some(Tab::Review),
                    Some(Tab::Changes),
                    Some(Tab::Context),
                    None,
                ],
            ),
            (
                true,
                vec![
                    Some(Tab::Activity),
                    Some(Tab::Review),
                    Some(Tab::Running),
                    Some(Tab::Changes),
                    Some(Tab::Context),
                    None,
                ],
            ),
        ] {
            cx.update(|window, cx| {
                pane.update(cx, |pane, cx| {
                    pane.running = running;
                    window.focus(&pane.panel.toggle, cx);
                    pane.panel.focus_open(window, cx);
                    assert!(pane.panel.focus.is_focused(window));
                    cx.notify();
                })
            });
            let header = cx.debug_bounds("companion-tabs").unwrap();
            assert_eq!(header.size.height, px(40.));
            assert!(cx.debug_bounds("companion-tab-more").is_none());
            let close = cx.debug_bounds("companion-close").unwrap();
            assert!(close.right() <= header.right());
            for tab in Tab::tabs(running) {
                let selector = match tab {
                    Tab::Activity => "companion-tab-Activity",
                    Tab::Review => "companion-tab-Review",
                    Tab::Running => "companion-tab-Running",
                    Tab::Changes => "companion-tab-Changes",
                    Tab::Context => "companion-tab-Context",
                };
                let bounds = cx.debug_bounds(selector).unwrap();
                assert_eq!(bounds.top(), close.top());
                assert_eq!(bounds.size.height, px(40.));
                assert!(bounds.right() <= close.left());
                let label = if tab == Tab::Review {
                    "Review 2"
                } else {
                    tab.label()
                };
                let min_width = (label.chars().count() as f32 * 6. * 11. / 12.).ceil();
                assert!(
                    bounds.size.width >= px(min_width),
                    "{selector} has room for its label"
                );
            }
            for _ in &expected {
                cx.update(|window, cx| window.focus_next(cx));
                cx.simulate_keystrokes("enter");
            }
            assert_eq!(std::mem::take(&mut *seen.borrow_mut()), expected);
            cx.update(|window, cx| {
                pane.update(cx, |pane, cx| {
                    pane.panel.focus_closed(window, cx);
                    assert!(pane.panel.toggle.is_focused(window));
                })
            });
        }
    }

    #[gpui::test]
    fn running_links_open_the_team_and_projects_views(cx: &mut gpui::TestAppContext) {
        struct Links(async_channel::Sender<super::super::Action>);
        impl Render for Links {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                div().children(
                    RUNNING_LINKS
                        .map(|(id, label, target)| ops_link(&self.0, id, label, target, palette)),
                )
            }
        }
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Links(tx));
        for (id, _, expected) in RUNNING_LINKS {
            let link = cx.debug_bounds(id).unwrap();
            cx.simulate_click(link.center(), Default::default());
            assert!(matches!(
                rx.try_recv(),
                Ok(super::super::Action::OpsNav(target)) if target.label() == expected.label()
            ));
        }
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn context_overview_draws_window_history_above_the_breakdown(cx: &mut gpui::TestAppContext) {
        struct Overview;
        impl Render for Overview {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(334.)).child(unreported_context_overview(
                    status("No context measurements yet.", false),
                    None,
                    "No context measurements yet.",
                    None,
                    Rc::new(|_| {}),
                    presentation::shell_palette("dark", true),
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Overview);
        let history = cx.debug_bounds("companion-context-history").unwrap();
        let breakdown = cx.debug_bounds("companion-v2-breakdown").unwrap();
        assert!(history.bottom() <= breakdown.top());
    }

    #[test]
    fn v2_context_categories_reconcile_without_fabricating_memory_or_tool_splits() {
        let breakdown = [
            ("System", 12_000),
            ("Tools", 7_000),
            ("User", 41_000),
            ("Assistant", 58_000),
            ("Reasoning", 12_000),
            ("Tool calls", 74_000),
            ("Other", 18_500),
        ];
        let (total, categories) = v2_context_categories(&breakdown, &ContextSources::default());
        assert_eq!(total, 222_500);
        assert_eq!(
            categories.iter().map(|cat| cat.label).collect::<Vec<_>>(),
            vec![
                "Conversation",
                "Tool results",
                "Source files",
                "Memory",
                "Instructions"
            ]
        );
        assert_eq!(
            categories.iter().filter_map(|cat| cat.tokens).sum::<u64>(),
            222_500
        );
        assert_eq!(categories[3].tokens, None);
        assert!(categories[3].gap_note.is_some());
        assert!(categories[1].children.iter().all(|c| c.tokens.is_none()));
    }

    #[test]
    fn tool_and_memory_parts_add_up_name_their_gaps_and_keep_empty_categories_at_zero() {
        let sources = ContextSources {
            shell: 3,
            search: 3,
            other_tools: 3,
            recall: Some(18),
            goal: Some(("Ship it".into(), "active".into())),
        };
        let (_, categories) = v2_context_categories(&[("Tool calls", 100)], &sources);
        let parts = &categories[1].children;
        assert_eq!(
            parts.iter().filter_map(|part| part.tokens).sum::<u64>(),
            100
        );
        assert_eq!(parts[2].label, "File reads & other tools");
        assert_eq!(categories[3].children[0].tokens, None);
        assert_eq!(categories[3].children[1].tokens, Some(18));
        assert_eq!(categories[3].tokens, None);
        assert_eq!(categories[4].children[2].label, "Session goal");
        assert_eq!(categories[4].children[2].tokens, None);
        let (_, empty) = v2_context_categories(&[], &ContextSources::default());
        assert!(empty[1].children.iter().all(|part| part.tokens == Some(0)));
    }

    #[test]
    fn compaction_turns_use_their_own_metrics_and_exclude_unrelated_markers() {
        use serde_json::json;
        let items = [
            json!({"type":"assistant","model":{"providerID":"fixture","id":"a"}, "time":{"completed":1},"diagnostics":{"contextUsed":200,"contextLimit":500}}),
            json!({"type":"assistant","model":{"providerID":"fixture","id":"b"}, "time":{"completed":2},"diagnostics":{"contextUsed":120,"contextLimit":500}}),
            json!({"type":"assistant","model":{"providerID":"fixture","id":"b"}, "time":{"completed":3},"diagnostics":{"contextUsed":110,"contextLimit":300}}),
            json!({"type":"compaction","jobID":"second","status":"completed","time":{"completed":4},"metrics":{"inputTokens":100,"retainedTokens":30}}),
            json!({"type":"compaction","jobID":"first","status":"completed","time":{"completed":4},"metrics":{"inputTokens":30,"retainedTokens":10}}),
            json!({"type":"compaction","jobID":"absent","status":"completed","time":{"completed":5}}),
            json!({"type":"assistant","model":{"providerID":"fixture","id":"b"}, "time":{"completed":6},"diagnostics":{"contextUsed":11,"contextLimit":300}}),
        ];
        let report = crate::companion::context_report(&items).unwrap().unwrap();
        assert_eq!(compaction_detail(&report.history, 1), None);
        assert_eq!(compaction_detail(&report.history, 2), None);
        let second = compaction_detail(&report.history, 3).unwrap();
        assert_eq!(
            (second.turn_step, second.before, second.after, second.delta),
            (4, Some(100), Some(30), Some(-70))
        );
        assert_eq!(report.history[3].used, Some(30));
        assert_eq!(
            compaction_detail(&report.history, 4).unwrap().delta,
            Some(-20)
        );
        assert_eq!(compaction_detail(&report.history, 5).unwrap().delta, None);
        assert_eq!(compaction_detail(&report.history, 6), None);
        assert_eq!(report.history[3].job_id.as_deref(), Some("second"));
        assert_eq!(report.history[4].job_id.as_deref(), Some("first"));
        assert_eq!(report.history[5].job_id.as_deref(), Some("absent"));
    }

    #[test]
    fn compaction_detail_never_infers_compaction_from_lower_count_alone() {
        let history = vec![
            crate::companion::ContextPoint {
                step: 0,
                used: Some(240_000),
                limit: Some(500_000),
                time: Some(1_000),
                compaction_tokens: None,
                job_id: None,
                marker: None,
            },
            crate::companion::ContextPoint {
                step: 1,
                used: Some(90_000),
                limit: Some(500_000),
                time: Some(2_000),
                compaction_tokens: None,
                job_id: None,
                marker: None,
            },
            crate::companion::ContextPoint {
                step: 2,
                used: None,
                limit: Some(500_000),
                time: Some(3_000),
                compaction_tokens: None,
                job_id: None,
                marker: Some("Compaction"),
            },
            crate::companion::ContextPoint {
                step: 3,
                used: Some(60_000),
                limit: Some(500_000),
                time: Some(4_000),
                compaction_tokens: None,
                job_id: None,
                marker: None,
            },
        ];
        assert_eq!(compaction_detail(&history, 1), None);
        let detail = compaction_detail(&history, 2).expect("marker point produces detail");
        assert_eq!(detail.before, Some(90_000));
        assert_eq!(detail.after, Some(60_000));
        assert_eq!(detail.delta, Some(-30_000));
    }

    #[test]
    fn context_screen_action_maps_14_15_40_41_without_fabricating_missing_targets() {
        let mut source = Some("old".to_owned());
        let mut expanded = Some("memory");
        let mut turn = Some(4);
        apply_context_screen(&mut source, &mut expanded, &mut turn, 14, None, None);
        assert_eq!(source, None);
        assert_eq!(expanded, None);
        assert_eq!(turn, None);

        apply_context_screen(&mut source, &mut expanded, &mut turn, 15, None, None);
        assert_eq!(expanded, Some("tools"));

        apply_context_screen(&mut source, &mut expanded, &mut turn, 40, None, None);
        assert_eq!(source, None);
        assert_eq!(expanded, None);
        assert_eq!(turn, None);

        apply_context_screen(
            &mut source,
            &mut expanded,
            &mut turn,
            40,
            Some("ses_child_1".to_owned()),
            None,
        );
        assert_eq!(source.as_deref(), Some("ses_child_1"));

        apply_context_screen(&mut source, &mut expanded, &mut turn, 41, None, None);
        assert_eq!(turn, None);

        apply_context_screen(&mut source, &mut expanded, &mut turn, 41, None, Some(2));
        assert_eq!(turn, Some(2));

        source = Some("ses_child_1".to_owned());
        expanded = None;
        apply_context_screen(&mut source, &mut expanded, &mut turn, 15, None, None);
        assert_eq!(source, None);
        assert_eq!(expanded, Some("tools"));

        source = Some("ses_child_1".to_owned());
        turn = None;
        apply_context_screen(&mut source, &mut expanded, &mut turn, 41, None, Some(1));
        assert_eq!(source, None);
        assert_eq!(turn, Some(1));
    }

    #[gpui::test]
    fn context_graph_spans_the_panel_and_selects_the_recorded_turn(cx: &mut gpui::TestAppContext) {
        struct History(Rc<std::cell::Cell<Option<usize>>>);
        impl Render for History {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let items = [120, 150, 90].into_iter().enumerate().map(|(index, count)| serde_json::json!({
                    "type": "assistant", "model": {"id": "fixture", "providerID": "fixture"},
                    "time": {"completed": index + 1}, "diagnostics": {"contextUsed": count, "contextLimit": 200}
                })).collect::<Vec<_>>();
                let report = crate::companion::context_report(&items).unwrap().unwrap();
                let selection = self.0.clone();
                div().w(px(300.)).child(context_history_chart(
                    &report,
                    None,
                    Rc::new(move |index| selection.set(index)),
                    presentation::shell_palette("dark", true),
                ))
            }
        }
        let selected = Rc::new(std::cell::Cell::new(None));
        let selection = selected.clone();
        let (_, cx) = cx.add_window_view(move |_, _| History(selection));
        let chart = cx.debug_bounds("companion-context-history").unwrap();
        let last = cx.debug_bounds("companion-context-point-3").unwrap();
        assert!(last.center().x > chart.center().x);
        cx.simulate_click(last.center(), Default::default());
        assert_eq!(selected.get(), Some(2));
    }

    #[gpui::test]
    fn unmeasured_context_history_keeps_plot_grid_visible(cx: &mut gpui::TestAppContext) {
        struct TestHistory;
        impl Render for TestHistory {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                let report = crate::companion::ContextReport {
                    used: 0,
                    estimated_window: false,
                    limit: 0,
                    breakdown: Vec::new(),
                    retained_messages: 0,
                    model: String::new(),
                    provider: String::new(),
                    variant: None,
                    stale: None,
                    history: Vec::new(),
                };
                div().w(px(334.)).p_3().child(context_history_chart(
                    &report,
                    None,
                    Rc::new(|_| {}),
                    palette,
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| TestHistory);
        let grid = cx
            .debug_bounds("companion-context-history")
            .expect("empty timeline grid must stay visible");
        assert_eq!(f32::from(grid.size.height), 48.);
    }

    #[gpui::test]
    fn empty_breakdown_context_overview_keeps_expandable_tools_and_ring_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TestEmptyBreakdown;
        impl Render for TestEmptyBreakdown {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                let report = crate::companion::ContextReport {
                    used: 0,
                    estimated_window: false,
                    limit: 0,
                    breakdown: Vec::new(),
                    retained_messages: 0,
                    model: String::new(),
                    provider: String::new(),
                    variant: None,
                    stale: None,
                    history: Vec::new(),
                };
                div().w(px(334.)).p_3().child(context_overview(
                    &report,
                    &ContextSources::default(),
                    Some("tools"),
                    None,
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    palette,
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| TestEmptyBreakdown);
        assert!(
            cx.debug_bounds("companion-context-ring-frame").is_some(),
            "missing ring frame on unreported context"
        );
        assert!(
            cx.debug_bounds("companion-context-category-chart")
                .is_none()
        );
        assert!(
            cx.debug_bounds("companion-v2-cat-tools").is_some(),
            "missing expandable tools row"
        );
        assert!(
            cx.debug_bounds("companion-v2-cat-tools-detail").is_some(),
            "missing expanded tools detail"
        );
        assert!(cx.debug_bounds("companion-context-history").is_some());
    }

    #[test]
    fn v2_empty_context_categories_keeps_all_five_groups_unreported_with_gap_notes() {
        let categories = v2_empty_context_categories("No context measurements yet.");
        assert_eq!(
            categories
                .iter()
                .map(|cat| (cat.id, cat.label))
                .collect::<Vec<_>>(),
            vec![
                ("conversation", "Conversation"),
                ("tools", "Tool results"),
                ("files", "Source files"),
                ("memory", "Memory"),
                ("instructions", "Instructions"),
            ]
        );
        for category in categories {
            assert_eq!(category.tokens, None);
            assert_eq!(category.gap_note, Some("No context measurements yet."));
            assert!(!category.children.is_empty());
            assert!(category.children.iter().all(|child| child.tokens.is_none()));
        }
    }

    #[gpui::test]
    fn unreported_context_renders_ring_frame_expandable_tools_and_timeline_without_chart_probe(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TestUnreported {
            expanded: Option<&'static str>,
        }
        impl Render for TestUnreported {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                div().w(px(334.)).p_3().child(unreported_context_overview(
                    status(
                        crate::companion::ContextReport::empty_history_caption(),
                        false,
                    ),
                    None,
                    crate::companion::ContextReport::empty_history_caption(),
                    self.expanded,
                    Rc::new(|_| {}),
                    palette,
                ))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| TestUnreported {
            expanded: Some("tools"),
        });
        let ring = cx
            .debug_bounds("companion-context-ring-frame")
            .expect("empty ring frame must render");
        assert_eq!(
            (f32::from(ring.size.width), f32::from(ring.size.height)),
            (104., 104.)
        );
        assert!(
            cx.debug_bounds("companion-context-category-chart")
                .is_none()
        );
        assert!(cx.debug_bounds("companion-v2-breakdown").is_some());
        assert!(cx.debug_bounds("companion-v2-cat-tools").is_some());
        assert!(cx.debug_bounds("companion-v2-cat-tools-detail").is_some());
        assert!(cx.debug_bounds("companion-context-history").is_some());
        let expanded_h = cx
            .debug_bounds("companion-v2-breakdown")
            .unwrap()
            .size
            .height;
        view.update(cx, |state, cx| {
            state.expanded = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("companion-v2-cat-tools-detail").is_none());
        let collapsed_h = cx
            .debug_bounds("companion-v2-breakdown")
            .unwrap()
            .size
            .height;
        assert!(expanded_h > collapsed_h);
    }

    #[gpui::test]
    fn surface_in_usage_dock_mode_routes_tab_and_close_returns(cx: &mut gpui::TestAppContext) {
        struct TestUsageSurface {
            seen: Rc<RefCell<Vec<&'static str>>>,
        }
        impl Render for TestUsageSurface {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div().size_full().child(
                    surface(
                        &cx.focus_handle(),
                        Surface {
                            context_scroll: ScrollHandle::new(),
                            usage_scroll: Some(ScrollHandle::new()),
                            measure: Rc::new(|label: &str| label.chars().count() as f32 * 7.),
                            selected: Tab::Context,
                            usage_mode: true,
                            running: false,
                            review_count: None,
                            narrow: false,
                            width: 358.,
                            tab_menu: false,
                            full: false,
                            palette: presentation::shell_palette("dark", true),
                        },
                        column().child(
                            div()
                                .id("usage-dock-marker")
                                .debug_selector(|| "usage-dock-marker".into()),
                        ),
                        Rc::new(move |action| match action {
                            Action::Tab(Tab::Context) => seen.borrow_mut().push("context"),
                            Action::Close => seen.borrow_mut().push("close"),
                            _ => {}
                        }),
                    )
                    .w(px(358.)),
                )
            }
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let trace = seen.clone();
        let (_, cx) = cx.add_window_view(move |_, _| TestUsageSurface { seen: trace });
        assert!(cx.debug_bounds("usage-dock-marker").is_some());
        let context_tab = cx.debug_bounds("companion-tab-Context").unwrap();
        cx.simulate_click(context_tab.center(), Default::default());
        let close = cx.debug_bounds("companion-close").unwrap();
        cx.simulate_click(close.center(), Default::default());
        assert_eq!(*seen.borrow(), vec!["context", "close"]);
    }

    #[gpui::test]
    fn usage_dock_surface_uses_compact_chrome_header_height(cx: &mut gpui::TestAppContext) {
        struct TestCompactUsageSurface;

        impl Render for TestCompactUsageSurface {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let focus = cx.focus_handle();
                div().w(px(358.)).h(px(640.)).flex().flex_col().child(
                    surface(
                        &focus,
                        Surface {
                            context_scroll: ScrollHandle::new(),
                            usage_scroll: Some(ScrollHandle::new()),
                            measure: Rc::new(|label| label.len() as f32 * 7.),
                            selected: Tab::Context,
                            usage_mode: true,
                            running: false,
                            review_count: None,
                            narrow: false,
                            width: 358.,
                            tab_menu: false,
                            full: false,
                            palette: presentation::shell_palette("dark", false),
                        },
                        column(),
                        Rc::new(|_| {}),
                    )
                    .w(px(358.)),
                )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| TestCompactUsageSurface);
        let header = cx
            .debug_bounds("companion-tabs")
            .expect("usage dock header chrome");
        assert!(
            header.size.height <= px(32.),
            "usage dock chrome should stay compact (<= 32px), got {:?}",
            header.size.height
        );
        assert!(cx.debug_bounds("companion-tab-Context").is_some());
        assert!(cx.debug_bounds("companion-close").is_some());
    }

    #[test]
    fn companion_show_from_usage_survives_async_chat_transition_and_close_stays_gated() {
        let mut pending = PendingOpen::default();

        assert!(!pending.defer_if_awaiting(Action::Show(Tab::Changes)));
        assert!(pending.action().is_none());

        pending.begin_page_intent(Page::Chat, Page::Usage);
        assert!(pending.is_awaiting_chat());
        assert!(pending.defer_if_awaiting(Action::Show(Tab::Changes)));
        assert!(matches!(pending.action(), Some(Action::Show(Tab::Changes))));

        assert!(!pending.defer_if_awaiting(Action::Close));
        assert!(!pending.defer_if_awaiting(Action::Toggle));
        assert!(!pending.defer_if_awaiting(Action::Context));
        assert!(matches!(pending.action(), Some(Action::Show(Tab::Changes))));

        assert!(matches!(
            pending.take_on_chat(),
            Some(Action::Show(Tab::Changes))
        ));
        assert!(!pending.is_awaiting_chat());
        assert!(pending.take_on_chat().is_none());

        pending.begin_page_intent(Page::Chat, Page::Usage);
        assert!(pending.defer_if_awaiting(Action::Show(Tab::Review)));
        pending.begin_page_intent(Page::Settings, Page::Usage);
        assert!(!pending.is_awaiting_chat());
        assert!(pending.take_on_chat().is_none());

        pending.begin_page_intent(Page::Chat, Page::Usage);
        assert!(pending.defer_if_awaiting(Action::Show(Tab::Activity)));
        pending.clear();
        assert!(!pending.is_awaiting_chat());
        assert!(pending.take_on_chat().is_none());
    }
}

#[cfg(test)]
mod entire_session_line_tests {
    #[test]
    fn the_line_says_whose_edits_are_listed_and_claims_no_complete_list() {
        assert_eq!(
            super::ENTIRE_SESSION_LISTS,
            "Lists edits by this Session and finished subagents. Some may be missing, such as from stopped or failed ones."
        );
        assert!(!super::ENTIRE_SESSION_LISTS.contains("every"));
        for note in [
            include_str!("../../../../docs/releases/v0.4.3-alpha.2.md"),
            include_str!("../../../../docs/releases/v0.4.3-alpha.3.md"),
            include_str!("../../../../docs/releases/v0.5.0-alpha.1.md"),
        ] {
            assert!(note.contains("edits by stopped or failed subagents are not listed there"));
            assert!(!note.contains("lists every change the Session made"));
        }
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_captured_diff_is_heard_as_shown() {
        let input = "@@ -1 +1 @@\n-old line\n+new line";
        let display = PatchDisplay {
            view: presentation::DiffView::Unified,
            wrap: true,
            available: 800.,
            palette: presentation::shell_palette("dark", true),
        };
        spoken_log::take();
        let _patch = formatted_patch("src/app.py", input, display, patch::parse(input).unwrap());
        assert_eq!(spoken_log::names(), [input]);
    }
}
