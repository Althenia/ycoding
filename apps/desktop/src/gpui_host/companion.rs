use super::*;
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
    ChildDetails(String),
    Shell(Option<String>),
    File(Option<String>),
    Turn(Option<String>),
    Navigate(Owner, SessionNavigation),
    FullChanges,
    Disclosure(&'static str),
    GuardrailDetails(usize),
    ChangePolicy(Owner, ui::SessionManage),
    ResetGoalDraft,
    StageAutonomy(Owner, usize, ui::Autonomy),
    ResetAutonomyDraft,
    SaveAutonomyDefault(Owner, ui::AutonomyCategory, bool),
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
    children: Vec<String>,
    shell: Option<String>,
    pub(super) path: Option<String>,
    pub(super) turn: Option<String>,
    pub(super) expanded_child: Option<String>,
    full: bool,
    tab_menu: bool,
    pub(super) expanded: Vec<&'static str>,
    guardrail_details: Vec<usize>,
    goal_baseline: Option<(String, String)>,
    goal_revision: Option<u64>,
    pub(super) pending_goal: Option<(Owner, String)>,
    context_scroll: ScrollHandle,
    autonomy_draft: Option<(ui::AutonomyModes, ui::AutonomyModes)>,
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
            children: Vec::new(),
            shell: None,
            path: None,
            turn: None,
            expanded_child: None,
            full: false,
            tab_menu: false,
            expanded: Vec::new(),
            guardrail_details: Vec::new(),
            goal_baseline: None,
            goal_revision: None,
            pending_goal: None,
            context_scroll: ScrollHandle::new(),
            autonomy_draft: None,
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

    fn companion_running(&self) -> bool {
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

    fn visible_companion_tab(&self) -> Tab {
        self.companion.state.visible_tab(self.companion_running())
    }

    pub(super) fn companion_full_changes(&self) -> bool {
        self.companion.state.open
            && self.visible_companion_tab() == Tab::Changes
            && self.companion.full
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
            if !self.companion.expanded.contains(&POLICY_TITLE) {
                self.companion.expanded.push(POLICY_TITLE);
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
                self.companion.children.clear();
                self.companion.expanded_child = None;
                self.companion.shell = None;
                self.companion.path = None;
                self.companion.turn = None;
                self.companion.full = false;
                self.companion.patch_scroll = ScrollHandle::new();
                self.companion.patch_layout = None;
                self.companion.expanded.clear();
                self.companion.guardrail_details.clear();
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
        if self.companion.state.tab == Tab::Running
            && !matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Reconnecting
            )
            && !self.companion_running()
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
            return;
        }
        if self.state.project_panel
            && matches!(action, Action::Toggle | Action::Show(_) | Action::Context)
        {
            self.write(Intent::ProjectPanel(false));
        }
        let was_open = self.inspector_open();
        let previous = self.visible_companion_tab();
        let action = if self.companion.reading && !self.companion.state.open {
            match action {
                Action::Toggle | Action::Close => {
                    self.reading_action(super::reading::Action::Right, window, cx);
                    return;
                }
                Action::Show(tab) => Action::Tab(tab),
                Action::Context => Action::Tab(Tab::Context),
                other => other,
            }
        } else {
            action
        };
        let change = match action {
            Action::Toggle => Some(self.companion.state.toggle()),
            Action::Close => Some(self.companion.state.set_open(false)),
            Action::Context if self.companion.owner.is_none() => {
                Some(self.companion.state.show(Tab::Context))
            }
            Action::Context => Some(self.companion.state.context()),
            Action::Show(tab) => Some(self.companion.state.show(tab)),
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
                self.companion.tab_menu = false;
                self.companion.state.select(tab, self.companion_running());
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
            Action::ChildDetails(id) => {
                self.companion.expanded_child =
                    (self.companion.expanded_child.as_ref() != Some(&id)).then_some(id);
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
                        let resets_goal = matches!(&change, ui::SessionManage::StopGoal { .. });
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
            Action::GuardrailDetails(index) => {
                if was_open && previous == Tab::Context {
                    if self.companion.guardrail_details.contains(&index) {
                        self.companion
                            .guardrail_details
                            .retain(|open| *open != index);
                    } else {
                        self.companion.guardrail_details.push(index);
                    }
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
        if open && (!was_open || tab != previous) {
            if !was_open {
                self.companion.focus_open(window, cx);
            }
            self.read_companion_tab(false);
        } else if was_open && !open {
            self.companion.full = false;
            if !self.atelier_workspace()
                && let Some(owner) = self.companion.owner.clone()
            {
                self.write(Intent::CloseCompanion(owner));
            }
            self.companion.focus_closed(window, cx);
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
        let content = if self.state.chat.session.is_none() && self.opening_session.is_none() {
            column().child(tab.new_chat_text())
        } else if self.companion.owner.is_none() && data.is_none() {
            column().child(status(
                "Session details are unavailable until the Session is connected.",
                false,
            ))
        } else {
            match tab {
                Tab::Activity | Tab::Running => self.companion_activity(data, tab, palette),
                Tab::Review => self.companion_review(window, cx),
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
                measure,
                selected: tab,
                narrow: !full && available < 400.,
                width: available,
                tab_menu: self.companion.tab_menu,
                running: self.companion_running(),
                review_count: crate::view::visible(
                    &self.state.chat.requests,
                    self.state.connection.revision(),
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
        let mut body = column().child(panels::caps("Decision queue", palette));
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
                .map_or(item.owner_session_id.as_str(), |row| row.title.as_str());
            let label = format!(
                "{} · {}",
                view::request_kind_label(&item.kind),
                view::safe_text(owner)
            );
            let id = format!("review-{}-{}", item.owner_session_id, item.id);
            let title = view::safe_text(&item.title);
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
            if selected && current {
                row = row.child(title).child(self.request_panel(window, cx));
            } else {
                row = row.child(title).child(shell::state_label(
                    "Waiting",
                    shell::Tone::Waiting,
                    palette,
                ));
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
        let heading = div()
            .scene_probe("companion-activity-heading")
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .pt_1()
            .pb(px(4.))
            .child(panels::caps(if running { "Live work" } else { "History" }, palette).min_w_0())
            .min_h(px(40.))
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
                            .role(Role::Status)
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("Reconnecting · Last confirmed"),
                    )
                },
                |row| {
                    row.child(
                        shell::text_action(
                            self.companion_button(
                                "refresh-companion-activity",
                                "Refresh",
                                None,
                                Action::Refresh,
                            ),
                            palette,
                        )
                        .flex_none(),
                    )
                },
            );
        let mut body = column().gap_2().px_3().pt_1().pb(px(16.));
        if !running && self.companion.docked {
            body = body.when_some(self.interaction_preview(), |body, preview| {
                body.child(preview)
            });
        }
        match data.map(|data| &data.activity) {
            Some(Read::Ready(activity)) => {
                let children = activity
                    .children
                    .iter()
                    .filter(|child| {
                        !running || crate::companion::activity_group(&child.status) == "Active"
                    })
                    .collect::<Vec<_>>();
                body = body.child(format!(
                    "Subagents · {} active · {} reported",
                    activity.active_total, activity.total
                ));
                let groups: &[&str] = if running {
                    &["Active"]
                } else {
                    &["Active", "Done", "Other reported states"]
                };
                if let Some(owner) = data.map(|data| &data.owner) {
                    for &group in groups {
                        let members = children
                            .iter()
                            .copied()
                            .filter(|child| {
                                crate::companion::activity_group(&child.status) == group
                            })
                            .collect::<Vec<_>>();
                        if group == "Other reported states" && members.is_empty() {
                            continue;
                        }
                        if running {
                            body = body.child(panels::caps(
                                &format!("{} active loaded", members.len()),
                                palette,
                            ));
                        } else {
                            body = body.child(panels::caps(
                                &format!("{group} · {} loaded", members.len()),
                                palette,
                            ));
                        }
                        if members.is_empty() {
                            body = body.child(if group == "Active" {
                                "No active subagents in the loaded results."
                            } else {
                                "No finished subagents in the loaded results."
                            });
                        }
                        for child in members {
                            let child_title = view::safe_text(&child.title);
                            let child_status =
                                view::safe_text(&crate::companion::words(&child.status));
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
                            let marker = if expanded { "⌄" } else { "›" };
                            let sender = self.sender.clone();
                            let id = child.session_id.clone();
                            let summary = div()
                                .flex()
                                .min_w_0()
                                .gap_2()
                                .items_start()
                                .child(marker)
                                .child(div().min_w_0().flex_1().child(child_title.clone()))
                                .when(!running, |row| {
                                    row.child(shell::state_mark(child_status.clone(), ink, dot))
                                });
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
                            .min_h(px(28.))
                            .px_0()
                            .hover(move |style| crate::gpui_host::shell::raise(style, palette));
                            let mut row = column()
                                .gap_1()
                                .border_t_1()
                                .border_color(rgb(palette.divider))
                                .py_1()
                                .child(toggle);
                            if running {
                                row = row.child(shell::state_mark(child_status, ink, dot));
                            }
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
                                for value in
                                    [&child.progress, &child.question].into_iter().flatten()
                                {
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
                            body = body.child(row);
                        }
                    }
                }
                if let Some(data) = data {
                    body = self.more_activity(body, data);
                }
                body = body.child(panels::caps("Shells", palette));
                let shells = activity
                    .shells
                    .iter()
                    .filter(|shell| !running || shell.status == "running")
                    .collect::<Vec<_>>();
                if shells.is_empty() {
                    body = body.child(if running {
                        "No running shells in the loaded results."
                    } else {
                        "No attributed shells in the loaded results."
                    });
                }
                for (index, shell) in shells.into_iter().enumerate() {
                    let open = !running && self.companion.shell.as_ref() == Some(&shell.id);
                    let label = format!(
                        "Shell {} · {}",
                        index + 1,
                        view::safe_text(&crate::companion::words(&shell.status))
                    );
                    let action = if running {
                        "Open output"
                    } else if open {
                        "⌄"
                    } else {
                        "›"
                    };
                    let sender = self.sender.clone();
                    let selection = (!open).then(|| shell.id.clone());
                    let line = div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(div().flex_1().min_w_0().child(label.clone()))
                        .child(div().text_color(rgb(palette.current_ink)).child(action));
                    body = body.child(
                        gpui_view::action_button_with_body(
                            format!("companion-shell-{}", shell.id),
                            line,
                            format!(
                                "{label} · {} shell output",
                                if open { "Close" } else { "Open" }
                            ),
                            None,
                            Rc::new(move || {
                                let _ = sender.try_send(super::Action::Companion(Action::Shell(
                                    selection.clone(),
                                )));
                            }),
                        )
                        .bg(rgb(palette.sheet))
                        .aria_expanded(open)
                        .px_0()
                        .min_h(px(32.))
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
                    );
                }
                if activity.unattributed_shell_count > 0 {
                    body = body.child(format!(
                        "{} shells without Session attribution are not included.",
                        activity.unattributed_shell_count
                    ));
                }
            }
            Some(Read::Failed(error)) => body = body.child(status(error, true)),
            Some(Read::Unavailable) => body = body.child("Activity unavailable."),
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
        if !running && let Some(id) = &self.companion.shell {
            body = body
                .child(panels::caps("Shell output", palette))
                .child(self.companion_button(
                    "close-shell-output",
                    "Close shell output",
                    None,
                    Action::Shell(None),
                ));
            match data.map(|data| &data.shell) {
                Some(Read::Ready(shell)) if &shell.id == id => {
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
                _ => body = body.child(status("Reading shell output…", false)),
            }
        }
        if !running && let Some(Read::Ready(activity)) = data.map(|data| &data.activity) {
            body = self.loaded_children(body, activity);
        }
        body = body.child(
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
                    body = self.companion_section(body, section, false);
                }
            }
            Some(Read::Failed(error)) => body = body.child(status(error, true)),
            Some(Read::Unavailable) => body = body.child("Bridge status unavailable."),
            _ => body = body.child(status("Reading bridge status…", false)),
        }
        column().child(heading).child(
            body.when(self.state.connection.revision().is_none(), |body| {
                body.child(view::connection_status(&self.state.connection))
            }),
        )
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

    fn inspector_disclosure(
        &self,
        key: &'static str,
        caption: &str,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        let open = self.companion.expanded.contains(&key);
        let selector = matches!(key, "Scope" | "View");
        let sender = self.sender.clone();
        let id = match key {
            "Scope" => "companion-scope",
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
                    rows = rows.child(format!("{}/", view::safe_text(&node.name)));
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
        body.child(
            self.companion_button(
                format!("companion-file-{path}"),
                format!(
                    "{} · +{} −{}",
                    view::safe_text(label),
                    file.additions,
                    file.deletions
                ),
                Some(selected == Some(path.as_str())),
                Action::File(Some(path.clone())),
            )
            .aria_label(format!(
                "{} · +{} −{}",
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
                body = body.child(self.compact_change_row(
                    display,
                    &file.path,
                    &file.patch,
                    Some((file.additions, file.deletions)),
                ));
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
        for group in &origins.groups {
            if group.files.is_empty() {
                body = body.child(self.compact_change_row(
                    display,
                    &group.path,
                    "",
                    Some((group.additions, group.deletions)),
                ));
            }
            for file in &group.files {
                let patch = file.patch.as_deref();
                body = body.child(self.compact_change_row(
                    display,
                    &file.path,
                    patch.unwrap_or_default(),
                    patch.map(crate::atelier::count_patch),
                ));
            }
        }
        body
    }

    fn compact_change_row(
        &self,
        display: PatchDisplay,
        path: &str,
        patch: &str,
        counts: Option<(u64, u64)>,
    ) -> Div {
        let palette = display.palette;
        let open = self.companion.path.as_deref() == Some(path);
        let sender = self.sender.clone();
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
                self.icon_button(
                    "refresh-context",
                    "Refresh insights",
                    super::icons::Icon::Refresh,
                    palette,
                    super::Action::Companion(Action::Refresh),
                ),
                chat.transcript_refresh_error
                    .as_ref()
                    .map(|_| "Refresh failed. Showing the last confirmed values."),
            ));
        match view::displayable(&chat.context, &self.state.connection) {
            Some(Some(report)) => body = body.child(context_overview(report, palette)),
            Some(None) => {
                body = body.child(
                    status(
                        crate::companion::ContextReport::empty_history_caption(),
                        false,
                    )
                    .pb_2(),
                )
            }
            None => {
                if let Read::Failed(error) = &chat.context {
                    body = body.child(
                        status(&format!("Could not read Context: {error}"), true)
                            .text_color(rgb(palette.danger_ink)),
                    );
                    if let Some(owner) = &self.companion.owner
                        && self.opening_session.is_none()
                        && owner.can_retry_context_report(&self.state)
                    {
                        body = body.child(
                            shell::text_action(
                                self.companion_button(
                                    "retry-context-report",
                                    "Refresh context",
                                    None,
                                    Action::RetryContextReport(owner.clone()),
                                ),
                                palette,
                            )
                            .px_0(),
                        );
                    }
                } else if matches!(chat.context, Read::Loading) {
                    body = body.child(status("Reading context measurements", false));
                } else {
                    body = body.child(status(
                        "Context is not loaded. Use Refresh insights to read it.",
                        false,
                    ));
                }
            }
        }
        let retained = |metric: Option<&crate::companion::Metric>| {
            metric.is_some_and(|metric| metric.value.is_some() && metric.error.is_some())
        };
        let own = data.map(|data| &data.accounting[Account::Session as usize]);
        let mut notices: Vec<AnyElement> = Vec::new();
        let failed = |label: &str| {
            status(
                &format!("The latest {label} read failed. Showing the last confirmed values."),
                true,
            )
            .text_color(rgb(palette.danger_ink))
            .pt_2()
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
                self.icon_button(
                    "companion-usage",
                    "Open usage",
                    super::icons::Icon::Gauge,
                    palette,
                    super::Action::Intent(Intent::Show(Page::Usage)),
                )
                .bg(rgb(palette.sheet)),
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
                body = body.child(compaction_lines(&context.compactions, palette));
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
        body.children(notices)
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
                    .child(panels::caps("Task", palette).flex_1())
                    .child(
                        panels::caps("Cost", palette)
                            .flex_none()
                            .w(px(72.))
                            .text_right(),
                    )
                    .child(
                        panels::caps("Status", palette)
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
                body = body.child(format!("{} recorded events", rows.len()));
                if rows.is_empty() {
                    body = body.child("No recorded guardrail decisions.");
                }
                for (index, row) in rows.iter().enumerate() {
                    let open = self.companion.guardrail_details.contains(&index);
                    let mut card =
                        column()
                            .gap_1()
                            .child(title(row.outcome))
                            .child(row.created.map_or_else(
                                || "Time unrecorded".into(),
                                crate::usage::utc_timestamp,
                            ))
                            .child(
                                row.action
                                    .as_deref()
                                    .map_or_else(|| "Action unrecorded".into(), view::safe_text),
                            )
                            .child(guardrail_field(
                                "Rule",
                                &row.rules.join(", "),
                                "Rule unrecorded",
                            ))
                            .child(guardrail_field(
                                "Scope",
                                row.scope.as_deref().unwrap_or_default(),
                                "Scope unrecorded",
                            ))
                            .child(guardrail_field(
                                "Resources",
                                &row.resources.join(", "),
                                "Resources unrecorded",
                            ))
                            .child(self.companion_button(
                                format!("companion-guardrail-details-{index}"),
                                "Decision details",
                                Some(open),
                                Action::GuardrailDetails(index),
                            ));
                    if open {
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

fn context_heading(label: &str, palette: presentation::ShellPalette) -> gpui::Stateful<Div> {
    div()
        .id(gpui::SharedString::from(format!("context-heading-{label}")))
        .role(Role::Heading)
        .aria_label(label.to_owned())
        .pb_1()
        .child(panels::caps(label, palette))
}

fn usage_rows(
    metric: Option<&crate::companion::Metric>,
    label: &str,
    connected: bool,
    palette: presentation::ShellPalette,
) -> Div {
    let mut body = column().gap_0().pb_2();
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
    jobs: &Result<Vec<crate::companion::Compaction>, String>,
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
        Ok(jobs) if jobs.is_empty() => body.child(status("No compactions.", false)),
        Ok(jobs) => body.children(jobs.iter().enumerate().map(|(index, job)| {
            div()
                .id(("companion-compaction", index))
                .role(Role::ListItem)
                .child(view::safe_text(&job.line()))
        })),
    }
}

fn context_overview(
    report: &crate::companion::ContextReport,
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
    body = body.child(context_heading("Estimated input by category", palette).pt_2());
    body = match (report.estimated_line(), report.stale) {
        (Some(line), _) => body
            .child(shell::mono().text_size(px(12.)).child(line))
            .child(estimated_context_section(report, palette)),
        (None, Some(_)) => body.child(status(
            "Categories are shown again after the next measured response.",
            false,
        )),
        (None, None) if report.breakdown.is_empty() => body.child(status(
            "This response did not include input categories.",
            false,
        )),
        (None, None) => body.child(status("0 estimated input tokens", false)),
    };
    body.child(context_heading("Context history", palette).pt_2())
        .child(context_history_chart(report, palette))
}

fn active_window(
    report: &crate::companion::ContextReport,
    palette: presentation::ShellPalette,
) -> Div {
    use crate::companion::ContextLevel;
    let Some((fraction, _, level)) = crate::companion::context_meter(report.used, report.limit)
    else {
        return column().child(status(
            "This response did not include a context limit.",
            false,
        ));
    };
    let [used, remaining, percent] = report.window_lines();
    let fill = match level {
        ContextLevel::Normal => palette.accent_graphic,
        ContextLevel::Warning => palette.warning_graphic,
        ContextLevel::Danger => palette.danger_graphic,
    };
    column()
        .gap_1()
        .pb_2()
        .child(shell::mono().child(used.clone()))
        .child(
            div()
                .id("companion-window-meter")
                .scene_probe("companion-window-meter")
                .role(Role::ProgressIndicator)
                .aria_label("Context window used")
                .aria_min_numeric_value(0.)
                .aria_max_numeric_value(100.)
                .aria_numeric_value(fraction * 100.)
                .aria_value(format!("{used} · {remaining} · {percent}"))
                .w_full()
                .h(px(3.))
                .my_1()
                .bg(rgb(palette.divider))
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(fraction as f32))
                        .bg(rgb(fill)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_3()
                .child(shell::mono().text_size(px(12.)).child(remaining))
                .child(shell::mono().text_size(px(12.)).child(percent)),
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

fn context_history_chart(
    report: &crate::companion::ContextReport,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    const HEIGHT: f32 = 48.;
    let mut chart = div()
        .id("companion-context-history")
        .debug_selector(|| "companion-context-history".into())
        .scene_probe("companion-context-history")
        .role(Role::List)
        .aria_label("Context history by completed step")
        .flex()
        .items_end()
        .gap(px(1.))
        .h(px(HEIGHT))
        .w_full()
        .overflow_hidden();
    let peak = report
        .history
        .iter()
        .filter_map(|point| point.limit)
        .max()
        .unwrap_or(report.limit)
        .max(1);
    for point in &report.history {
        let height = point
            .used
            .map(|used| (used as f32 / peak as f32).min(1.) * HEIGHT);
        let detail = point.detail();
        chart = chart.child(
            div()
                .id(format!("companion-context-point-{}", point.step))
                .role(Role::ListItem)
                .aria_label(detail.clone())
                .tooltip(super::icons::hint(&detail, palette))
                .flex_1()
                .min_w(px(2.))
                .max_w(px(12.))
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .when(point.marker.is_some(), |slot| {
                    slot.border_l_1().border_color(rgb(palette.warning_graphic))
                })
                .when_some(height, |slot, height| {
                    slot.child(
                        div()
                            .w_full()
                            .h(px(height.max(1.)))
                            .bg(rgb(palette.accent_graphic)),
                    )
                }),
        );
    }
    let measured = report.history.iter().any(|point| point.used.is_some());
    let mut body = column().gap_1().when(measured, |body| body.child(chart));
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
    let mut rows = Vec::new();
    if cache.read_reported {
        rows.push(("Cache read", tokens(cache.cache_read)));
    }
    if cache.write_reported {
        rows.push(("Cache write", tokens(cache.cache_write)));
    }
    if let Some(tenths) = cache.hit_tenths {
        rows.push(("Hit ratio", format!("{}.{:01}%", tenths / 10, tenths % 10)));
    }
    rows.push(("Uncached input", tokens(cache.uncached_input)));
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
    palette: presentation::ShellPalette,
) -> Div {
    let total = report.estimated_tokens().unwrap_or(1);
    let mut offset = 0.;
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
        let share = *count as f64 / total as f64;
        let color = context_category_color(label, palette);
        if *count > 0 {
            arcs.push((offset, share, color));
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
        .child(context_category_ring(total, palette.subtle, arcs))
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

fn context_category_ring(total: u128, track: u32, arcs: Vec<(f64, f64, u32)>) -> impl IntoElement {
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
                    paint_context_ring_arc(center, 40., 8., 0., 1., track, window);
                    for &(offset, share, color) in &arcs {
                        paint_context_ring_arc(center, 40., 8., offset, share, color, window);
                    }
                },
            )
            .size_full(),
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
    measure: Rc<dyn Fn(&str) -> f32>,
    selected: Tab,
    running: bool,
    review_count: Option<usize>,
    narrow: bool,
    width: f32,
    tab_menu: bool,
    full: bool,
    palette: presentation::ShellPalette,
}

const TAB_GAP: f32 = 12.;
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
    let (row_height, gap, text) = if surface.narrow {
        (32., TAB_GAP_NARROW, 11.)
    } else {
        (40., TAB_GAP, 12.)
    };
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
        let selected = tab == surface.selected;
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
        let selected = tab == surface.selected;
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
                content.min_w_0().when(
                    !matches!(surface.selected, Tab::Activity | Tab::Running),
                    |body| body.p_3(),
                ),
                format!("companion-in-{}", surface.selected.label()),
            ),
        )
        .when(surface.selected == Tab::Context, |panel| {
            panel.track_scroll(&surface.context_scroll)
        })
        .into_any_element()
    };
    column()
        .id("session-companion")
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
        .border_l_1()
        .border_color(rgb(surface.palette.subtle))
        .child(tabs)
        .child(body)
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
        .font_family("Menlo")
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
    div()
        .w_full()
        .px_1()
        .bg(rgb(diff_well(kind, palette)))
        .text_color(rgb(diff_color(kind, palette)))
        .when(matches!(kind, Kind::Added), |row| {
            row.scene_probe("reading-diff-added")
        })
        .when(matches!(kind, Kind::Removed), |row| {
            row.scene_probe("reading-diff-removed")
        })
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
        .font_family("Menlo")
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
            div()
                .flex()
                .w_full()
                .bg(rgb(diff_well(cell.kind, palette)))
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
        body = body
            .bg(rgb(diff_well(cell.kind, palette)))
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

fn diff_well(kind: Kind, palette: presentation::ShellPalette) -> u32 {
    match kind {
        Kind::Context => palette.recess,
        Kind::Added => palette.success_tonal,
        Kind::Removed => palette.danger_tonal,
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
        .font_family("Menlo")
        .when(!wrap, |region| region.flex().overflow_x_scroll())
        .child(
            div()
                .debug_selector(|| format!("captured-patch-text-{path}"))
                .min_w_0()
                .when(!wrap, |text| text.flex_none().whitespace_nowrap())
                .child(patch),
        )
}

fn status(value: &str, error: bool) -> gpui::Stateful<Div> {
    div()
        .id("companion-status")
        .role(if error { Role::Alert } else { Role::Status })
        .child(view::safe_text(value))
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

#[cfg(test)]
mod tests {
    use super::*;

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
                            measure: Rc::new(|label: &str| label.chars().count() as f32 * 7.),
                            selected: Tab::Context,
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
                                measure: Rc::new(|label: &str| label.chars().count() as f32 * 6.),
                                selected: Tab::Context,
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
            assert_eq!(header.size.height, px(32.));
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
                assert_eq!(bounds.size.height, px(32.));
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
}
