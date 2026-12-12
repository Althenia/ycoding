use super::*;
use crate::companion::patch::{self, Cell, Kind, Row};
use crate::{
    companion::{
        Companion, Owner, Query, Request, Section, SessionNavigation, SessionPolicy, Snapshot, Tab,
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
    Tab(Tab),
    Refresh,
    RetryContextReport(Owner),
    Read(Query),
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
    path: Option<String>,
    turn: Option<String>,
    full: bool,
    expanded: Vec<&'static str>,
    guardrail_details: Vec<usize>,
    goal_baseline: Option<(String, String)>,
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
            full: false,
            expanded: Vec::new(),
            guardrail_details: Vec::new(),
            goal_baseline: None,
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

    fn companion_running(&self) -> bool {
        self.companion.owner.is_some()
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
    }

    fn autonomy_default_intent(
        &self,
        owner: &Owner,
        category: ui::AutonomyCategory,
        reset: bool,
    ) -> Option<Intent> {
        if !self.companion.state.open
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
            ui::SessionManage::SetGoal { text, previous } => {
                self.inputs.contains_key(GOAL_FIELD)
                    && self.companion.expanded.contains(&POLICY_TITLE)
                    && self.field_text(GOAL_FIELD).trim() == text
                    && &self.companion.goal_baseline == previous
            }
            ui::SessionManage::ApplyAutonomy { previous, modes } => {
                self.companion.expanded.contains(&POLICY_TITLE)
                    && self.companion.autonomy_draft == Some((*previous, *modes))
            }
            _ => true,
        }
    }

    fn read_companion(&mut self, query: Query) {
        if (self.companion.state.open
            || (matches!(query, Query::Activity | Query::Context) && self.atelier_workspace()))
            && let Some(owner) = &self.companion.owner
        {
            if query == Query::Context && self.companion.state.open {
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
            self.atelier_workspace().then_some(Query::Context),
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
        {
            return Some(
                changes
                    .turns
                    .iter()
                    .find(|entry| &entry.id == turn)
                    .map(|entry| entry.files.as_slice())
                    .unwrap_or_default(),
            );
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
        let docked = Companion::docked(window.viewport_size().width.into());
        if self.companion.docked != docked {
            self.companion.docked = docked;
            self.hide_companion_preview();
        }
        let owner = Owner::current(&self.state);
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
        }
        if let Some(Snapshot {
            activity: Read::Ready(activity),
            ..
        }) = self.companion_data()
        {
            let running = activity.active_total > 0
                || activity
                    .shells
                    .iter()
                    .any(|shell| shell.status == "running");
            let mut ids = activity
                .children
                .iter()
                .map(|child| child.session_id.clone())
                .collect::<Vec<_>>();
            ids.sort_unstable();
            self.companion.running_children = running;
            if self.companion.children != ids {
                self.companion.children = ids;
                if self.visible_companion_tab() == Tab::Context {
                    self.read_companion(Query::Context);
                }
            }
        }
        if self.companion.state.tab == Tab::Running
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
        let was_open = self.companion.state.open;
        let previous = self.visible_companion_tab();
        let change = match action {
            Action::Toggle => Some(self.companion.state.toggle()),
            Action::Close => Some(self.companion.state.set_open(false)),
            Action::Context if self.companion.owner.is_none() => {
                Some(self.companion.state.show(Tab::Context))
            }
            Action::Context => Some(self.companion.state.context()),
            Action::Show(tab) => Some(self.companion.state.show(tab)),
            Action::Tab(tab) => {
                self.companion.state.select(tab, self.companion_running());
                if tab != previous {
                    window.focus(&self.companion.focus, cx);
                }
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
                    let resets_goal = matches!(&change, ui::SessionManage::StopGoal { .. });
                    self.prompt(
                        "Confirm Session action",
                        &change.prompt(),
                        &["Cancel", "Confirm"],
                        window,
                        cx,
                        move |root, _, _| {
                            if root.companion.state.open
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
        let open = self.companion.state.open;
        let tab = self.visible_companion_tab();
        if (was_open && !open) || tab != previous {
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
                Tab::Changes => self.companion_changes(data, palette, available),
                Tab::Context => self.companion_context(data, palette, goal_field),
            }
        };
        let sender = self.sender.clone();
        surface(
            &self.companion.focus,
            Surface {
                selected: tab,
                running: self.companion_running(),
                review_count: crate::view::visible(
                    &self.state.chat.requests,
                    self.state.connection.revision(),
                )
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| matches!(item.kind, ui::RequestKind::Review(_)))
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
            .gap_2()
            .child(panels::caps("Decision queue", palette));
        let requests = match &self.state.chat.requests {
            Read::Unavailable => return body.child("Reviews unavailable."),
            Read::Loading => return body.child("Loading reviews…"),
            Read::Failed(error) => return body.child(view::safe_text(error)),
            Read::Ready(requests)
                if self.state.connection.revision() == Some(requests.revision) =>
            {
                requests.clone()
            }
            Read::Ready(_) => return body.child("Reviews unavailable."),
        };
        let reviews: Vec<_> = requests
            .value
            .iter()
            .filter(|item| matches!(item.kind, ui::RequestKind::Review(_)))
            .collect();
        if reviews.is_empty() {
            return body.child("No pending reviews.");
        }
        for item in reviews {
            let key = gpui_view::RequestKey::new(requests.revision, item);
            let label = gpui_view::request_label(item);
            body = body.child(
                column()
                    .min_w_0()
                    .child(
                        self.button(
                            format!("review-{}-{}", item.owner_session_id, item.id),
                            &label,
                            Some(
                                self.request
                                    .as_ref()
                                    .is_some_and(|editor| editor.key == key),
                            ),
                            super::Action::OpenRequest(key),
                        ),
                    )
                    .child(view::display(&item.details)),
            );
        }
        if self
            .request
            .as_ref()
            .is_some_and(|editor| matches!(editor.item.kind, ui::RequestKind::Review(_)))
        {
            body = body.child(self.request_panel(window, cx));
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
            .px(px(20.))
            .pt(px(if running { 16. } else { 12. }))
            .pb(px(4.))
            .child(
                panels::caps(
                    if running {
                        "Running work"
                    } else {
                        "Activity timeline"
                    },
                    palette,
                )
                .min_w_0(),
            )
            .child(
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
            );
        let mut body = column()
            .gap_2()
            .px(px(20.))
            .pt(px(if running { 8. } else { 16. }))
            .pb(px(16.));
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
                        if !running {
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
                            let child_status = view::safe_text(&child.status);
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
                            let row = column()
                                .gap_1()
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .bg(rgb(palette.sheet))
                                .border_1()
                                .border_color(rgb(palette.divider))
                                .when(group == "Active", |row| {
                                    row.border_color(rgb(palette.accent_graphic))
                                })
                                .child(
                                    shell::text_action(
                                        self.companion_button(
                                            format!("companion-child-{}", child.session_id),
                                            child_title.clone(),
                                            None,
                                            Action::Navigate(
                                                owner.clone(),
                                                SessionNavigation::ActivityChild(
                                                    child.session_id.clone(),
                                                ),
                                            ),
                                        )
                                        .aria_label(format!("{child_title} · {child_status}")),
                                        palette,
                                    )
                                    .px_0(),
                                )
                                .child(shell::state_mark(child_status, ink, dot))
                                .when_some(child.agent.as_ref(), |body, agent| {
                                    body.child(
                                        shell::mono()
                                            .text_size(px(11.))
                                            .text_color(rgb(palette.current_ink))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(format!("◆ {}", view::safe_text(agent))),
                                    )
                                })
                                .when_some(child.model.as_ref(), |body, model| {
                                    body.child(
                                        shell::mono()
                                            .text_size(px(11.))
                                            .text_color(rgb(palette.secondary_ink))
                                            .child(view::safe_text(model)),
                                    )
                                })
                                .when_some(child.progress.as_ref(), |body, progress| {
                                    body.child(view::safe_text(progress))
                                })
                                .when_some(child.question.as_ref(), |body, question| {
                                    body.child(view::safe_text(question))
                                });
                            body = body.child(row);
                        }
                    }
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
                for shell in shells {
                    body = body
                        .child(self.companion_button(
                            format!("companion-shell-{}", shell.id),
                            format!(
                                "{} · {}",
                                view::safe_text(&shell.id),
                                view::safe_text(&shell.status)
                            ),
                            Some(self.companion.shell.as_ref() == Some(&shell.id)),
                            Action::Shell(Some(shell.id.clone())),
                        ))
                        .child(view::safe_text(&shell.directory));
                }
                if activity.unattributed_shell_count > 0 {
                    body = body.child(format!(
                        "{} shells without Session attribution are not included.",
                        activity.unattributed_shell_count
                    ));
                }
                if let Some(data) = data {
                    body = self.more_activity(body, data);
                }
                if !running {
                    body = self.loaded_children(body, activity);
                }
            }
            Some(Read::Failed(error)) => body = body.child(status(error, true)),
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
                        .child(view::safe_text(&shell.directory))
                        .child(view::safe_text(&shell.status))
                        .child(format!("Started: {}", shell.started))
                        .when_some(shell.completed, |body, value| {
                            body.child(format!("Completed: {value}"))
                        })
                        .when_some(shell.pid, |body, value| body.child(format!("PID: {value}")))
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
        body = body
            .child(panels::caps("Bridge activity", palette))
            .child(self.companion_button(
                "refresh-bridges",
                "Refresh bridges",
                None,
                Action::Read(Query::Bridges),
            ));
        match data.map(|data| &data.bridges) {
            Some(Read::Ready(sections)) => {
                for section in sections {
                    body = self.companion_section(body, section, false);
                }
            }
            Some(Read::Failed(error)) => body = body.child(status(error, true)),
            _ => body = body.child(status("Reading bridge status…", false)),
        }
        column()
            .child(heading)
            .child(body.child(view::connection_status(&self.state.connection)))
    }

    fn loaded_children(&self, mut body: Div, activity: &crate::workspace::Activity) -> Div {
        let Some(owner) = &self.companion.owner else {
            return body;
        };
        let rows = view::displayable(&self.state.sessions, &self.state.connection);
        if let Some(rail) = rows {
            body = body.child(title("Child Sessions"));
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
            body.child("Only loaded Sessions and current execution status are shown.")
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
            body = body.child("More subagents may be available.");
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

    fn companion_changes(
        &self,
        data: Option<&Snapshot>,
        palette: presentation::ShellPalette,
        available: f32,
    ) -> Div {
        let full = self.companion_full_changes();
        let mut body = column().gap_2().child(title("Captured changes"))
            .child(self.companion_button("full-companion-changes",if full { "Compact changes view" } else { "Open full changes page" },None,Action::FullChanges).track_focus(&self.companion.full_toggle))
            .child(self.companion_button("refresh-companion-changes","Refresh changes",None,Action::Refresh))
            .child("Captured changes belong to this Session. Turn filters cover loaded captured inputs.");
        let prefs = self.appearance.diff;
        let files_width = crate::companion::full_diff_navigation_width(prefs.view, available - 1.);
        let display = PatchDisplay {
            view: prefs.view,
            wrap: prefs.wrap,
            available: if full {
                available - 1. - files_width
            } else {
                // Compact content has two 12-point insets and a leading border.
                available.min(320.) - 25.
            },
            palette,
        };
        let sender = self.sender.clone();
        body = body.child(changes_display_controls(
            prefs,
            full,
            Rc::new(move |change| {
                let _ = sender.try_send(super::Action::Presentation(change));
            }),
        ));
        let mut filters = column();
        let mut missing_turn = false;
        match data.map(|data| &data.changes) {
            Some(Read::Ready(changes)) => {
                if changes.partial {
                    body = body.child(status(
                        "Turn filters cover the first 50 captured inputs.",
                        false,
                    ));
                }
                if !changes.turns.is_empty() {
                    filters = filters.child(self.companion_button(
                        "all-companion-changes",
                        "Entire Session",
                        Some(self.companion.turn.is_none()),
                        Action::Turn(None),
                    ));
                    for entry in &changes.turns {
                        let selected = self.companion.turn.as_ref() == Some(&entry.id);
                        filters = filters.child(self.companion_button(
                            format!("companion-turn-{}", entry.id),
                            format!(
                                "{} · {}",
                                view::safe_text(&entry.kind),
                                view::safe_text(&entry.id)
                            ),
                            Some(selected),
                            Action::Turn(Some(entry.id.clone())),
                        ));
                    }
                }
                missing_turn = self
                    .companion
                    .turn
                    .as_ref()
                    .is_some_and(|id| !changes.turns.iter().any(|entry| &entry.id == id));
            }
            Some(Read::Failed(error)) => {
                body = body.child(status(
                    &format!("Turn filters could not be read. Showing Session changes. {error}"),
                    true,
                ))
            }
            _ => body = body.child(status("Reading captured turns…", false)),
        }
        match &self.state.chat.files {
            Read::Ready(_)
                if view::displayable(&self.state.chat.files, &self.state.connection).is_some() => {}
            Read::Failed(error) => {
                body = body.child(status(error, true));
            }
            _ => {
                body = body.child(status("Reading captured changes…", false));
            }
        }
        let empty = if missing_turn {
            "This turn is no longer available."
        } else if self.companion.turn.is_some() {
            "No captured changes for this turn."
        } else {
            "No captured file changes."
        };
        if !full {
            body = body.child(filters);
            if let Some(files) = self.captured_files() {
                if files.is_empty() {
                    body = body.child(empty);
                }
                for file in files {
                    body = self.change_row(
                        body,
                        file,
                        &file.path,
                        self.companion.path.as_deref(),
                        Some(display),
                    );
                }
            }
            return body;
        }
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
                    choices = self.change_row(choices, file, &file.path, selected, None);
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
                rows = self.change_row(rows, file, &node.name, selected, None);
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
        compact: Option<PatchDisplay>,
    ) -> Div {
        let path = &file.path;
        let selected = selected == Some(path.as_str());
        let label = format!(
            "{} · +{} −{}",
            view::safe_text(label),
            file.additions,
            file.deletions
        );
        body.child(
            self.companion_button(
                format!("companion-file-{path}"),
                label,
                Some(selected),
                Action::File((!selected || compact.is_none()).then(|| path.clone())),
            )
            .aria_label(format!(
                "{} · +{} −{}",
                view::safe_text(path),
                file.additions,
                file.deletions
            )),
        )
        .when_some(compact.filter(|_| selected), |body, display| {
            body.child(display_patch(path, &file.patch, display))
        })
    }

    fn companion_context(
        &self,
        data: Option<&Snapshot>,
        palette: presentation::ShellPalette,
        goal_field: Option<AnyElement>,
    ) -> Div {
        let transcript =
            view::displayable(&self.state.chat.context_transcript, &self.state.connection);
        let mut body = column()
            .gap_2()
            .child(title("Context"))
            .child(self.companion_button(
                "refresh-context",
                "Refresh insights",
                None,
                Action::Read(Query::Context),
            ));
        body = match &self.state.chat.context {
            Read::Ready(_)
                if view::displayable(&self.state.chat.context, &self.state.connection)
                    .is_some() =>
            {
                match view::displayable(&self.state.chat.context, &self.state.connection).unwrap() {
                    Some(report) if report.stale.is_none() => {
                        let active = column()
                            .gap_1()
                            .child(title("Active window"))
                            .child(format!(
                                "{} of {} tokens · {} remaining",
                                report.used,
                                report.limit,
                                report.limit.saturating_sub(report.used)
                            ))
                            .child(format!(
                                "Latest response · {}/{}",
                                view::safe_text(&report.provider),
                                view::safe_text(&report.model),
                            ));
                        body.child(estimated_context_section(report, active, palette))
                    }
                    Some(report) => body.child(status(report.stale.unwrap_or_default(), false)),
                    None => body.child("No response has reported context usage."),
                }
            }
            Read::Failed(error) => {
                let mut failure = body.child(status(error, true));
                if let Some(owner) = &self.companion.owner
                    && self.opening_session.is_none()
                    && owner.can_retry_context_report(&self.state)
                {
                    failure = failure.child(self.companion_button(
                        "retry-context-report",
                        "Refresh context",
                        None,
                        Action::RetryContextReport(owner.clone()),
                    ));
                }
                failure
            }
            _ => body.child(status("Reading context usage…", false)),
        };
        if let Some(cache) = transcript.and_then(|data| data.cache.as_ref()) {
            body = body.child(step_cache_diagnostics(cache));
        }
        match data.map(|data| &data.context) {
            Some(Read::Ready(context)) => {
                body = body.child(self.companion_guardrail_history(&context.guardrails));
                for section in &context.sections {
                    body = self.companion_section(
                        body,
                        section,
                        matches!(
                            section.label,
                            "Diagnostics" | "Loaded child task costs" | "Compaction history"
                        ),
                    );
                }
            }
            Some(Read::Failed(error)) => body = body.child(status(error, true)),
            _ => body = body.child(status("Reading Session diagnostics and costs…", false)),
        }
        if let Some(data) = data {
            body = self.more_activity(body, data);
        }
        body = body.child(self.button(
            "companion-usage",
            "Open usage",
            None,
            super::Action::Intent(Intent::Show(Page::Usage)),
        ));
        body = self.companion_policy_footer(body, goal_field);
        if let Some(rows) = transcript.map(|data| &data.retained) {
            const LABEL: &str = "Retained transcript messages";
            let open = self.companion.expanded.contains(&LABEL);
            body = body.child(self.companion_button(
                "companion-retained-transcript",
                format!("{LABEL} · {}", rows.len()),
                Some(open),
                Action::Disclosure(LABEL),
            ));
            if open && !rows.is_empty() {
                let mut retained = column()
                    .id("companion-retained-transcript-list")
                    .role(Role::List)
                    .aria_label(LABEL);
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
        body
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
                panel = panel.child(detail);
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
                        } else if policy.goal != self.companion.goal_baseline {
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
        if self.state.session_action.busy
            || self.state.session_action.uncertain.as_deref() == Some(owner.session.as_str())
        {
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

    fn companion_section(&self, body: Div, section: &Section, disclosure: bool) -> Div {
        let open = self.companion.expanded.contains(&section.label);
        let body = if disclosure {
            body.child(self.companion_button(
                section.label,
                section.label,
                Some(open),
                Action::Disclosure(section.label),
            ))
        } else {
            body.child(title(section.label))
        };
        if !disclosure || open {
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

fn step_cache_diagnostics(cache: &crate::companion::StepCache) -> impl IntoElement {
    const LABEL: &str = "Step & prompt cache diagnostics";
    let mut body = column()
        .id("companion-step-cache")
        .role(Role::Region)
        .aria_label(LABEL)
        .child(title(LABEL));
    for (label, count) in [
        ("Uncached input", cache.uncached_input),
        ("Output", cache.output),
        ("Reasoning", cache.reasoning),
        ("Cache read", cache.cache_read),
        ("Cache write", cache.cache_write),
    ] {
        body = body.child(format!("{label}: {}", crate::team::count(count)));
    }
    if let Some(tenths) = cache.hit_tenths {
        body = body.child(format!("Hit ratio: {}.{}%", tenths / 10, tenths % 10));
    }
    body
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
    active: Div,
    palette: presentation::ShellPalette,
) -> Div {
    let Some(total) = report.estimated_tokens() else {
        return active.child("Per-category token breakdown is not reported for this turn.");
    };
    let mut offset = 0.;
    let mut arcs = Vec::with_capacity(report.breakdown.len());
    let mut legend = column()
        .scene_probe("companion-context-category-legend")
        .child(title("Estimated input tokens"))
        .child(
            "Estimated categories are separate from reported window usage and cumulative spend.",
        );
    for (label, count) in &report.breakdown {
        let share = *count as f64 / total as f64;
        let color = context_category_color(label, palette);
        if *count > 0 {
            arcs.push((offset, share, color));
            offset += share;
        }
        legend = legend.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(8.)).flex_none().rounded_sm().bg(rgb(color)))
                .child(format!("{label}: {count} · {:.1}%", share * 100.)),
        );
    }
    column()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(context_category_ring(total, palette.subtle, arcs))
                .child(active),
        )
        .child(legend)
}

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
    let total = u64::try_from(total).map_or_else(|_| total.to_string(), crate::companion::compact);
    div()
        .id("companion-context-category-chart")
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
        .child(
            column()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .gap_0()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(total))
                .child(div().text_xs().child("estimated")),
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

pub(super) fn layout(
    content: impl IntoElement,
    pane: gpui::Stateful<Div>,
    docked: bool,
    full: bool,
) -> Div {
    let root = div()
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_h_0()
        .min_w_0();
    if full {
        root.child(pane.flex_1().min_w_0())
    } else if docked {
        root.child(content).child(pane.w(px(320.)).flex_none())
    } else {
        root.child(content).child(
            pane.absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(320.))
                .max_w_full(),
        )
    }
}

struct Surface {
    selected: Tab,
    running: bool,
    review_count: Option<usize>,
    full: bool,
    palette: presentation::ShellPalette,
}

fn surface(
    focus: &FocusHandle,
    surface: Surface,
    content: Div,
    action: Rc<dyn Fn(Action)>,
) -> gpui::Stateful<Div> {
    let mut tabs = div()
        .scene_probe("companion-tabs")
        .debug_selector(|| "companion-tabs".into())
        .flex()
        .gap_1()
        .items_end()
        .flex_none()
        .h(px(40.))
        .bg(rgb(surface.palette.chrome))
        .min_w_0()
        .px(px(10.))
        .text_size(px(12.))
        .border_b_1()
        .border_color(rgb(surface.palette.divider));
    let palette = surface.palette;
    for tab in Tab::tabs(surface.running) {
        let action = action.clone();
        let id = format!("companion-tab-{}", tab.label());
        let label = if tab == Tab::Review {
            surface
                .review_count
                .map_or_else(|| "Review".to_owned(), |count| format!("Review {count}"))
        } else {
            tab.label().to_owned()
        };
        let selected = tab == surface.selected;
        tabs = tabs.child(
            gpui_view::action_button_with_body(
                id.clone(),
                div().min_w_0().truncate().child(label.clone()),
                label,
                Some(selected),
                Rc::new(move || action(Action::Tab(tab))),
            )
            .debug_selector(|| id)
            .flex()
            .flex_initial()
            .min_w_0()
            .h(px(40.))
            .items_center()
            .px_0()
            .py_0()
            .rounded_none()
            .border_b_2()
            .border_color(if selected {
                rgb(palette.accent_graphic).into()
            } else {
                gpui::transparent_black()
            })
            .text_color(rgb(if selected {
                palette.current_ink
            } else {
                palette.secondary_ink
            }))
            .when(!selected, |button| {
                button.hover(move |style| style.text_color(rgb(palette.ink)))
            }),
        );
    }
    tabs = tabs.child(
        gpui_view::action_button(
            "companion-close".into(),
            "×".into(),
            "Close companion".into(),
            None,
            Rc::new(move || action(Action::Close)),
        )
        .debug_selector(|| "companion-close".into())
        .flex()
        .flex_none()
        .ml_auto()
        .text_color(rgb(palette.tertiary_ink))
        .w(px(32.))
        .h(px(40.))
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
        .into_any_element()
    };
    column()
        .id("session-companion")
        .scene_probe("companion")
        .role(Role::Group)
        .aria_label("Session companion")
        .track_focus(focus)
        .occlude()
        .min_h_0()
        .bg(rgb(surface.palette.chrome))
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
            .role(Role::RadioButton),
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
                .map(|line| {
                    let kind = match line.as_bytes().first() {
                        Some(b'+') => Kind::Added,
                        Some(b'-') => Kind::Removed,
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
                }),
        )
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
            .child(diff_number("Before".into()))
            .child(diff_number("After".into()))
            .child("Code")
    };
    body = body.child(
        heading
            .bg(rgb(display.palette.chrome))
            .text_color(rgb(display.palette.secondary_ink))
            .border_b_1()
            .border_color(rgb(display.palette.divider)),
    );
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
        body = body.child(match row {
            Row::Hunk(text) => div()
                .bg(rgb(display.palette.current))
                .text_color(rgb(display.palette.current_ink))
                .child(view::safe_text(text)),
            Row::Line { old, new } if split => div()
                .flex()
                .w_full()
                .child(diff_half().child(diff_cell(old, display.palette)))
                .child(diff_half().child(diff_cell(new, display.palette))),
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
                    .bg(rgb(diff_well(cell.kind, display.palette)))
                    .child(diff_line_number(old))
                    .child(diff_line_number(new))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_color(rgb(diff_color(cell.kind, display.palette)))
                            .child(format!("{prefix}{}", view::safe_text(cell.text))),
                    )
            }
        });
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

fn diff_cell(cell: Option<Cell<'_>>, palette: presentation::ShellPalette) -> Div {
    let mut body = div().flex().w_full().min_w_0();
    if let Some(cell) = cell {
        body = body
            .bg(rgb(diff_well(cell.kind, palette)))
            .child(diff_line_number(Some(cell)))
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
        DisplayValue::Empty => column().child("Not reported."),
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
                                selected: Tab::Context,
                                running: self.running,
                                review_count: Some(123),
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
                assert_eq!(bounds.bottom(), close.bottom());
                assert!(bounds.right() <= close.left());
                let min_width = if tab == Tab::Review { 54. } else { 36. };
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
    fn companion_overlays_at_the_width_floor_and_docks_without_covering_the_conversation(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Empty;
        impl Render for Empty {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        for (width, full, conversation, pane_origin, pane_width) in [
            (1000., false, Some(1000.), 680., 320.),
            (1181., false, Some(861.), 861., 320.),
            (1181., true, None, 0., 1181.),
        ] {
            let main_bounds = Rc::new(RefCell::new(None));
            let pane_bounds = Rc::new(RefCell::new(None));
            let main = main_bounds.clone();
            let side = pane_bounds.clone();
            cx.draw(
                gpui::point(px(0.), px(0.)),
                size(px(width), px(600.)),
                move |_, _| {
                    layout(
                        div().flex_1().min_w_0().child(
                            gpui::canvas(
                                move |bounds, _, _| {
                                    *main.borrow_mut() = Some(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .size_full(),
                        ),
                        div().id("companion-layout").child(
                            gpui::canvas(
                                move |bounds, _, _| {
                                    *side.borrow_mut() = Some(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .size_full(),
                        ),
                        Companion::docked(f64::from(width)),
                        full,
                    )
                    .size_full()
                },
            );
            assert_eq!(
                main_bounds.borrow().map(|bounds| bounds.size.width),
                conversation.map(px)
            );
            let pane = pane_bounds.borrow().unwrap();
            assert_eq!(
                (pane.origin.x, pane.size.width),
                (px(pane_origin), px(pane_width))
            );
        }
    }
}
