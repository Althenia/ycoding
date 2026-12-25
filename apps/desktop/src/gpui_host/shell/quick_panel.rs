use std::rc::Rc;

use gpui::{AnyElement, Div, FontWeight, Role, Stateful, div, prelude::*, px, rgb};

use super::{
    HeaderGlyph, alpha, glow, header_glyph,
    icons::{Icon, icon},
};
use crate::{
    companion::{SessionPolicy, Tab},
    gpui_host::{Action, Desktop, Pane, companion, meeting},
    gpui_view::{self, SceneProbe},
    live_control::{Access, Capability, Report},
    management,
    presentation::ShellPalette,
    ui::{
        Autonomy, AutonomyModes, ExecutionMode, Intent, Page, Read, SessionManage, SessionRow,
        State,
    },
    view,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) enum Kind {
    Sessions,
    Settings,
}

impl Kind {
    pub(in crate::gpui_host) fn id(self) -> &'static str {
        match self {
            Self::Sessions => "quick-panel-sessions",
            Self::Settings => "quick-panel-settings",
        }
    }

    pub(in crate::gpui_host) fn title(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) struct DockReset {
    pub close_left_sessions: bool,
    pub close_companion: bool,
    pub companion_tab: Option<Tab>,
    pub quick_panel: Option<Kind>,
}

pub(in crate::gpui_host) fn transition_for_screen(id: usize) -> Option<DockReset> {
    match id {
        1..=3 => Some(DockReset {
            close_left_sessions: true,
            close_companion: true,
            companion_tab: None,
            quick_panel: None,
        }),
        4 => Some(DockReset {
            close_left_sessions: true,
            close_companion: true,
            companion_tab: None,
            quick_panel: Some(Kind::Sessions),
        }),
        5 | 13 => Some(DockReset {
            close_left_sessions: true,
            close_companion: false,
            companion_tab: Some(if id == 13 {
                Tab::Running
            } else {
                Tab::Activity
            }),
            quick_panel: None,
        }),
        6 => Some(DockReset {
            close_left_sessions: true,
            close_companion: true,
            companion_tab: None,
            quick_panel: Some(Kind::Settings),
        }),
        _ => None,
    }
}

pub(in crate::gpui_host) const PANEL_TABS: [(Tab, &str); 4] = [
    (Tab::Activity, "Activity"),
    (Tab::Running, "Running"),
    (Tab::Changes, "Changes"),
    (Tab::Context, "Context"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PermissionRow {
    pub capability: Capability,
    pub access: Access,
    pub status_text: &'static str,
}

const MAC_PERMISSIONS: [Capability; 3] = [
    Capability::Accessibility,
    Capability::ScreenRecording,
    Capability::Microphone,
];

pub(super) fn mac_permission_rows(report: Option<&Report>) -> Vec<PermissionRow> {
    MAC_PERMISSIONS
        .into_iter()
        .map(|capability| {
            let access = report.map_or(Access::Unknown, |report| report.access(capability));
            let status_text = match access {
                Access::Granted => "Ready",
                Access::Missing => "Off",
                Access::Unsupported => "Unsupported",
                Access::Unknown => "Unknown",
            };
            PermissionRow {
                capability,
                access,
                status_text,
            }
        })
        .collect()
}

pub(super) fn session_archive_intent(revision: u64, row: &SessionRow) -> Intent {
    Intent::ArchiveListed {
        revision,
        session_id: row.id.clone(),
        archived: !(row.archived || row.removed),
    }
}

pub(super) fn session_remove_intent(revision: u64, row: &SessionRow) -> Intent {
    Intent::RemoveListed {
        revision,
        session_id: row.id.clone(),
    }
}

pub(super) fn autonomy_is_on(policy: &SessionPolicy) -> bool {
    policy
        .modes()
        .is_some_and(|modes| modes.0.contains(&Autonomy::Auto))
}

fn autonomy_label(policy: &SessionPolicy) -> String {
    let label = match policy.modes() {
        Some(AutonomyModes([a, b, c])) if a == b && b == c => {
            if a != Autonomy::ApproveForMe {
                return "Autonomy".to_owned();
            }
            a.label()
        }
        Some(_) => "Mixed",
        None => "Unknown",
    };
    format!("Autonomy · {label}")
}

pub(super) fn sandbox_is_on(policy: &SessionPolicy) -> bool {
    policy.execution == ExecutionMode::Sandboxed
}

pub(super) fn next_autonomy_modes(policy: &SessionPolicy) -> Option<AutonomyModes> {
    let modes = policy.modes()?;
    let target = if modes.0.contains(&Autonomy::Auto) {
        Autonomy::Manual
    } else {
        Autonomy::Auto
    };
    Some(AutonomyModes([target, target, target]))
}

pub(super) fn next_execution_mode(policy: &SessionPolicy) -> ExecutionMode {
    if policy.execution == ExecutionMode::Sandboxed {
        ExecutionMode::FullAccess
    } else {
        ExecutionMode::Sandboxed
    }
}

fn section_heading(title: &'static str, palette: ShellPalette) -> Div {
    div()
        .pt(px(12.))
        .text_size(px(17.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(title)
}

fn chevron_right(color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let scale = f32::from(bounds.size.width.min(bounds.size.height)) / 16.;
            let p = |x: f32, y: f32| origin + gpui::point(px(x * scale), px(y * scale));
            let mut path = gpui::PathBuilder::stroke(px(1.6 * scale.max(0.75)));
            path.move_to(p(6., 3.5));
            path.line_to(p(10.5, 8.));
            path.line_to(p(6., 12.5));
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(16.))
    .flex_none()
}

fn switch_track(on: bool, palette: ShellPalette) -> Div {
    let track_bg = if on {
        palette.accent_graphic
    } else {
        palette.field_edge
    };
    let knob_bg = if on { palette.on_accent } else { palette.ink };
    div()
        .relative()
        .flex_none()
        .w(px(40.))
        .h(px(23.))
        .rounded(px(14.))
        .bg(rgb(track_bg))
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(px(if on { 20. } else { 3. }))
                .size(px(17.))
                .rounded_full()
                .bg(rgb(knob_bg)),
        )
}

enum QuickRow {
    Item,
    Current,
    Destination,
    Primary,
}

impl Desktop {
    pub(in crate::gpui_host) fn quick_panel_view(
        &self,
        kind: Kind,
        state: &State,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        let mut panel_nav = div()
            .flex()
            .justify_between()
            .flex_none()
            .items_center()
            .h(px(41.))
            .px(px(7.))
            .pb(px(6.))
            .border_b_1()
            .border_color(rgb(palette.divider));
        for (tab, label) in PANEL_TABS {
            let tx = self.sender.clone();
            panel_nav = panel_nav.child(
                gpui_view::action_button_with_body(
                    format!("{}-tab-{label}", kind.id()),
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(palette.secondary_ink))
                        .child(label),
                    label.into(),
                    Some(false),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Companion(
                            crate::gpui_host::companion::Action::Show(tab),
                        ));
                    }),
                )
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .h(px(34.))
                .px(px(6.))
                .py_0()
                .rounded(px(10.))
                .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
                .focus_visible(move |style| style.shadow(glow(palette))),
            );
        }

        let body = match kind {
            Kind::Sessions => self.quick_sessions_body(state, palette),
            Kind::Settings => self.quick_settings_body(state, palette),
        };

        div()
            .id(kind.id())
            .scene_probe(kind.id())
            .role(Role::Group)
            .aria_label(kind.title())
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(rgb(palette.sheet))
            .border_l_1()
            .border_color(rgb(palette.divider))
            .child(panel_nav)
            .child(
                div()
                    .id(format!("{}-body", kind.id()))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(19.))
                    .py(px(17.))
                    .child(body),
            )
    }

    fn quick_list_button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        lead: AnyElement,
        row: QuickRow,
        palette: ShellPalette,
        action: Action,
    ) -> Stateful<Div> {
        let label = label.into();
        let active = matches!(row, QuickRow::Current);
        let mint = matches!(row, QuickRow::Primary);
        let trailing_chevron = matches!(row, QuickRow::Primary | QuickRow::Destination);
        let ink = if mint || active {
            palette.current_ink
        } else {
            palette.secondary_ink
        };
        let tx = self.sender.clone();
        gpui_view::action_button_with_body(
            id.into(),
            div()
                .flex()
                .items_center()
                .w_full()
                .min_w_0()
                .gap(px(10.))
                .child(lead)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(15.))
                        .line_height(px(22.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(ink))
                        .child(label.clone()),
                )
                .when(trailing_chevron, |row| row.child(chevron_right(ink))),
            label,
            Some(active),
            Rc::new(move || {
                let _ = tx.try_send(action.clone());
            }),
        )
        .flex()
        .items_center()
        .w_full()
        .min_h(px(42.))
        .px(px(9.))
        .py(px(10.))
        .rounded(px(10.))
        .when(active, |btn| btn.shadow(Vec::new()))
        .when(active || mint, |btn| {
            btn.bg(alpha(
                palette.accent_graphic,
                if active { 0.14 } else { 0.08 },
            ))
        })
        .hover(move |style| style.bg(rgb(palette.hover)))
        .focus_visible(move |style| style.shadow(glow(palette)))
    }

    fn quick_sessions_body(&self, state: &State, palette: ShellPalette) -> Div {
        let connected = state.connection.revision().is_some();
        let mut stack = div().flex().flex_col().gap(px(11.));

        stack = stack.child(self.quick_list_button(
            "quick-session-library",
            "Session library",
            icon(Icon::MessagesSquare, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Destination,
            palette,
            Action::Intent(Intent::Show(Page::Sessions)),
        ));

        let new_chat: AnyElement = if connected {
            let tx = self.sender.clone();
            gpui_view::action_button_with_body(
                "quick-new-session".into(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(icon(Icon::Plus, 16., palette.ink))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child("New session"),
                    ),
                "New session".into(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(Action::Intent(Intent::NewChat));
                }),
            )
            .flex()
            .items_center()
            .self_start()
            .h(px(40.))
            .px(px(15.))
            .rounded(px(11.))
            .border_1()
            .border_color(rgb(palette.field_edge))
            .bg(rgb(palette.hover))
            .hover(move |style| style.border_color(rgb(palette.accent_line)))
            .focus_visible(move |style| style.shadow(glow(palette)))
            .into_any_element()
        } else {
            gpui_view::disabled_button(
                "quick-new-session".into(),
                "New session",
                "New session".into(),
            )
            .self_start()
            .h(px(40.))
            .px(px(15.))
            .rounded(px(11.))
            .into_any_element()
        };
        stack = stack.child(new_chat);

        match view::displayable_at(&state.sessions, &state.connection) {
            Some((page, actionable)) => {
                if page.next.is_none()
                    && !page
                        .items
                        .iter()
                        .any(|row| row.parent_id.is_none() && view::session_listed(row))
                {
                    stack = stack.child(
                        div()
                            .text_size(px(14.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child("No sessions yet."),
                    );
                } else {
                    for row in page
                        .items
                        .iter()
                        .filter(|row| row.parent_id.is_none() && view::session_listed(row))
                        .take(12)
                    {
                        if state.pending_archives.contains(&row.id) {
                            stack = stack.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .min_h(px(42.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child("Updating Sessions…"),
                            );
                            continue;
                        }
                        if row.archived || row.removed {
                            if let Some(revision) = actionable {
                                stack = stack.child(self.quick_list_button(
                                    format!("quick-session-restore-{}", row.id),
                                    format!("Restore {}", view::safe_text(&row.title)),
                                    icon(Icon::Undo, 16., palette.secondary_ink).into_any_element(),
                                    QuickRow::Item,
                                    palette,
                                    Action::Intent(session_archive_intent(revision, row)),
                                ));
                            }
                            continue;
                        }
                        let selected = state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|session| session.id == row.id);
                        let title = view::safe_text(&row.title);
                        let ink = if selected {
                            palette.current_ink
                        } else {
                            palette.secondary_ink
                        };
                        let lead = icon(Icon::MessageSquare, 17., ink).into_any_element();
                        if let Some(revision) = actionable {
                            let select = self.quick_list_button(
                                format!("quick-session-{}", row.id),
                                title.clone(),
                                lead,
                                if selected {
                                    QuickRow::Current
                                } else {
                                    QuickRow::Item
                                },
                                palette,
                                Action::Intent(Intent::SelectSession {
                                    revision,
                                    session_id: row.id.clone(),
                                }),
                            );
                            let archive_intent = session_archive_intent(revision, row);
                            let tx = self.sender.clone();
                            let archive = gpui_view::action_button_with_body(
                                format!("quick-session-archive-{}", row.id),
                                icon(Icon::Folder, 16., palette.secondary_ink),
                                format!("Archive {title}"),
                                None,
                                Rc::new(move || {
                                    let _ = tx.try_send(Action::Intent(archive_intent.clone()));
                                }),
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .size(px(32.))
                            .p_0()
                            .rounded(px(10.))
                            .hover(move |style| style.bg(rgb(palette.hover)))
                            .focus_visible(move |style| style.shadow(glow(palette)));
                            let remove_intent = session_remove_intent(revision, row);
                            let remove_tx = self.sender.clone();
                            let remove = gpui_view::action_button_with_body(
                                format!("quick-session-remove-{}", row.id),
                                icon(Icon::Trash, 16., palette.secondary_ink),
                                format!("Remove {title}"),
                                None,
                                Rc::new(move || {
                                    let _ =
                                        remove_tx.try_send(Action::Intent(remove_intent.clone()));
                                }),
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .size(px(32.))
                            .p_0()
                            .rounded(px(10.))
                            .hover(move |style| style.bg(rgb(palette.hover)))
                            .focus_visible(move |style| style.shadow(glow(palette)));
                            stack = stack.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(div().flex_1().min_w_0().child(select))
                                    .child(archive)
                                    .child(remove),
                            );
                        } else {
                            stack = stack.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .min_h(px(42.))
                                    .px(px(9.))
                                    .text_size(px(15.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(lead)
                                    .child(div().flex_1().min_w_0().truncate().child(title)),
                            );
                        }
                    }
                }
            }
            None => {
                let text = match &state.sessions {
                    Read::Failed(_) => "Couldn't read your Sessions.",
                    Read::Loading | Read::Unavailable if connected => "Gathering your Sessions…",
                    _ => "Sessions unavailable.",
                };
                stack = stack.child(
                    div()
                        .text_size(px(14.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(text),
                );
            }
        }

        stack = stack.child(section_heading("Meetings", palette));
        let history = &state.meeting;
        let current = history.current(state.connection.revision())
            && meeting::meeting_location(state, &self.draft).as_ref() == Some(&history.directory);
        let active_room = history
            .room
            .as_ref()
            .filter(|room| current && room.active());
        if let Some(room) = active_room {
            let title = room
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map_or_else(|| "Live meeting".to_owned(), view::safe_text);
            stack = stack.child(self.quick_list_button(
                "quick-meeting-live",
                title,
                header_glyph(HeaderGlyph::AudioLines, 18., palette.current_ink).into_any_element(),
                QuickRow::Current,
                palette,
                Action::ComposerDestination(24),
            ));
        }
        if !current || history.recents.is_empty() && active_room.is_none() {
            stack = stack.child(
                self.quick_list_button(
                    "quick-meeting-open",
                    "Meetings",
                    header_glyph(HeaderGlyph::AudioLines, 18., palette.secondary_ink)
                        .into_any_element(),
                    QuickRow::Destination,
                    palette,
                    Action::ComposerDestination(23),
                ),
            );
        } else {
            for recent in history.recents.iter().take(6) {
                let title = view::safe_text(&recent.title);
                stack = stack.child(self.quick_list_button(
                    format!("quick-meeting-{}", recent.meeting_id),
                    title,
                    icon(Icon::File, 18., palette.secondary_ink).into_any_element(),
                    QuickRow::Item,
                    palette,
                    Action::Meeting(meeting::Action::OpenRecent(recent.clone())),
                ));
            }
        }

        stack
    }

    fn quick_settings_body(&self, state: &State, palette: ShellPalette) -> Div {
        let mut stack = div().flex().flex_col().gap(px(11.));

        stack = stack.child(self.quick_list_button(
            "quick-all-settings",
            "All settings",
            header_glyph(HeaderGlyph::Settings2, 18., palette.current_ink).into_any_element(),
            QuickRow::Primary,
            palette,
            Action::ComposerDestination(49),
        ));

        stack = stack.child(section_heading(
            if state.chat.session.is_some() {
                "Session controls"
            } else {
                "New session defaults"
            },
            palette,
        ));
        let owner = crate::companion::Owner::current(state);
        let policy = self.current_companion_policy();

        let autonomy_row: AnyElement = match (&owner, policy) {
            (Some(owner), Some(policy)) => {
                let on = autonomy_is_on(policy);
                let action = policy.modes().zip(next_autonomy_modes(policy)).and_then(
                    |(previous, modes)| {
                        crate::companion::policy_intent(
                            state,
                            owner,
                            SessionManage::ApplyAutonomy { previous, modes },
                        )
                    },
                );
                self.quick_switch_row(
                    "quick-switch-autonomy",
                    autonomy_label(policy),
                    on,
                    palette,
                    action.map(Action::Intent),
                )
            }
            (None, _) if state.chat.session.is_none() => {
                let on = self.draft.autonomy == Some(Autonomy::Auto);
                let next = if on {
                    Some(Autonomy::Manual)
                } else {
                    Some(Autonomy::Auto)
                };
                self.quick_switch_row(
                    "quick-switch-autonomy",
                    format!(
                        "Autonomy · {}",
                        self.draft.autonomy.map_or("Default", Autonomy::label)
                    ),
                    on,
                    palette,
                    (!self.draft.locked()).then_some(Action::Autonomy(next)),
                )
            }
            _ => self.quick_switch_row(
                "quick-switch-autonomy",
                "Autonomy · Unknown",
                false,
                palette,
                None,
            ),
        };
        stack = stack.child(autonomy_row);

        let sandbox_row: AnyElement = match (&owner, policy) {
            (Some(owner), Some(policy)) => {
                let on = sandbox_is_on(policy);
                let action = crate::companion::policy_intent(
                    state,
                    owner,
                    SessionManage::SetExecution {
                        expected: Some(policy.execution),
                        execution: next_execution_mode(policy),
                    },
                );
                self.quick_switch_row(
                    "quick-switch-sandbox",
                    if on {
                        "Sandbox".to_owned()
                    } else {
                        format!("Sandbox · {}", policy.execution.label())
                    },
                    on,
                    palette,
                    action.map(Action::Intent),
                )
            }
            _ => self.quick_switch_row(
                "quick-switch-sandbox",
                "Sandbox · Unknown",
                false,
                palette,
                None,
            ),
        };
        stack = stack.child(sandbox_row);

        let facts = self.footer_facts();
        let (goal_state, _, _) = SessionPolicy::labels(policy);
        let goal_label = match policy.and_then(|p| p.goal.as_ref()) {
            Some((text, _)) => format!("{goal_state} · {}", view::safe_text(text)),
            None => goal_state,
        };
        stack = stack.child(self.quick_list_button(
            "quick-goal",
            goal_label,
            icon(Icon::Gauge, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::Companion(companion::Action::InspectGoal),
        ));

        let agent_label = facts
            .agent
            .as_deref()
            .map_or_else(|| "Default agent".to_owned(), view::safe_text);
        stack = stack.child(self.quick_list_button(
            "quick-agent",
            agent_label,
            icon(Icon::People, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::System(management::Tab::AgentsSkills),
        ));

        let reasoning_label = match (facts.model.as_deref(), facts.effort.as_deref()) {
            (Some(model), Some(effort)) => format!("Reasoning · {model} {effort}"),
            (Some(model), None) => format!("Reasoning · {model}"),
            _ => "Choose model".to_owned(),
        };
        stack = stack.child(self.quick_list_button(
            "quick-reasoning",
            reasoning_label,
            icon(Icon::Sliders, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::Pane(Pane::Models),
        ));

        stack = stack.child(section_heading("Preferences", palette));
        stack = stack.child(self.quick_list_button(
            "quick-voice",
            "Voice & audio",
            header_glyph(HeaderGlyph::AudioWaveform, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::ComposerDestination(28),
        ));
        stack = stack.child(self.quick_list_button(
            "quick-live-control",
            "Live Control",
            header_glyph(HeaderGlyph::MousePointer2, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::ComposerDestination(31),
        ));
        stack = stack.child(self.quick_list_button(
            "quick-appearance",
            "Appearance",
            icon(Icon::Grid, 18., palette.secondary_ink).into_any_element(),
            QuickRow::Item,
            palette,
            Action::ComposerDestination(49),
        ));

        stack = stack.child(section_heading("On this Mac", palette));
        let report = self.live_view().and_then(|view| view.report.as_ref());
        let rows = mac_permission_rows(report);
        if report.is_none() {
            stack = stack.child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("Permission state is unavailable until Live Control reports it."),
            );
        }
        for row in rows {
            let status_ink = match row.access {
                Access::Granted => palette.success_ink,
                Access::Missing => palette.warning_ink,
                Access::Unsupported | Access::Unknown => palette.tertiary_ink,
            };
            let right: AnyElement = if row.access == Access::Missing {
                let tx = self.sender.clone();
                gpui_view::action_button_with_body(
                    format!("quick-mac-open-{}", row.capability.label()),
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(palette.current_ink))
                        .child("Open"),
                    format!("Open {} setup", row.capability.label()),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::ComposerDestination(31));
                    }),
                )
                .px_1()
                .py_0()
                .rounded(px(6.))
                .hover(move |style| style.bg(rgb(palette.hover)))
                .focus_visible(move |style| style.shadow(glow(palette)))
                .into_any_element()
            } else {
                div()
                    .text_size(px(15.))
                    .text_color(rgb(status_ink))
                    .child(row.status_text)
                    .into_any_element()
            };
            stack = stack.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .min_h(px(24.))
                    .text_size(px(15.))
                    .text_color(rgb(palette.ink))
                    .child(row.capability.label())
                    .child(right),
            );
        }

        stack
    }

    fn quick_switch_row(
        &self,
        id: &'static str,
        label: impl Into<String>,
        on: bool,
        palette: ShellPalette,
        action: Option<Action>,
    ) -> AnyElement {
        let label = label.into();
        let content = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if action.is_some() {
                        palette.ink
                    } else {
                        palette.tertiary_ink
                    }))
                    .child(label.clone()),
            )
            .child(switch_track(on, palette));
        let Some(action) = action else {
            return div()
                .id(id)
                .role(Role::Switch)
                .aria_label(format!("{label}, unavailable"))
                .flex()
                .items_center()
                .w_full()
                .min_h(px(45.))
                .px(px(9.))
                .rounded(px(10.))
                .opacity(0.6)
                .child(content)
                .into_any_element();
        };
        let tx = self.sender.clone();
        gpui_view::action_button_with_body(
            id.into(),
            content,
            label,
            Some(on),
            Rc::new(move || {
                let _ = tx.try_send(action.clone());
            }),
        )
        .role(Role::Switch)
        .flex()
        .items_center()
        .w_full()
        .min_h(px(45.))
        .px(px(9.))
        .py_0()
        .rounded(px(10.))
        .hover(move |style| style.bg(rgb(palette.hover)))
        .focus_visible(move |style| style.shadow(glow(palette)))
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_control::{Access, Capability, Report};
    use crate::ui::{Autonomy, AutonomyModes, ExecutionMode, SessionRow};

    #[test]
    fn screen_transitions_close_stale_side_panes_and_route_04_05_06_to_right_dock() {
        for id in 1..=3 {
            let reset = transition_for_screen(id).expect("workspace screen transition");
            assert!(
                reset.close_left_sessions,
                "screen {id} closes left sessions"
            );
            assert!(reset.close_companion, "screen {id} closes right companion");
            assert_eq!(reset.companion_tab, None);
            assert_eq!(reset.quick_panel, None);
        }

        let sessions = transition_for_screen(4).expect("screen 04 transition");
        assert!(sessions.close_left_sessions);
        assert!(sessions.close_companion);
        assert_eq!(sessions.companion_tab, None);
        assert_eq!(sessions.quick_panel, Some(Kind::Sessions));

        let activity = transition_for_screen(5).expect("screen 05 transition");
        assert!(activity.close_left_sessions);
        assert!(!activity.close_companion);
        assert_eq!(activity.companion_tab, Some(Tab::Activity));
        assert_eq!(activity.quick_panel, None);

        let running = transition_for_screen(13).expect("Running opens next to the conversation");
        assert_eq!(running.companion_tab, Some(Tab::Running));
        assert!(!running.close_companion);

        let settings = transition_for_screen(6).expect("screen 06 transition");
        assert!(settings.close_left_sessions);
        assert!(settings.close_companion);
        assert_eq!(settings.companion_tab, None);
        assert_eq!(settings.quick_panel, Some(Kind::Settings));

        assert_eq!(transition_for_screen(0), None);
        assert_eq!(transition_for_screen(7), None);
    }

    #[test]
    fn mac_permission_rows_never_fabricate_ready_when_report_is_missing_or_unknown() {
        let missing = mac_permission_rows(None);
        assert_eq!(missing.len(), 3);
        assert!(
            missing.iter().all(|row| row.access == Access::Unknown),
            "no report means Unknown, never Ready"
        );
        assert!(missing.iter().all(|row| row.status_text != "Ready"));

        let mut caps = serde_json::Map::new();
        caps.insert("accessibility".into(), serde_json::json!("granted"));
        caps.insert("screenRecording".into(), serde_json::json!("missing"));
        caps.insert("microphone".into(), serde_json::json!("unsupported"));
        let report = Report {
            capabilities: caps,
            ..Report::default()
        };
        let rows = mac_permission_rows(Some(&report));
        assert_eq!(
            rows.iter()
                .map(|row| (row.capability, row.access, row.status_text))
                .collect::<Vec<_>>(),
            vec![
                (Capability::Accessibility, Access::Granted, "Ready"),
                (Capability::ScreenRecording, Access::Missing, "Off"),
                (Capability::Microphone, Access::Unsupported, "Unsupported"),
            ]
        );
    }

    #[test]
    fn quick_panel_metadata_and_toggle_helpers_use_real_session_intents() {
        assert_eq!(Kind::Sessions.id(), "quick-panel-sessions");
        assert_eq!(Kind::Sessions.title(), "Sessions");
        assert_eq!(Kind::Settings.id(), "quick-panel-settings");
        assert_eq!(Kind::Settings.title(), "Settings");

        assert_eq!(
            PANEL_TABS.map(|(_, label)| label),
            ["Activity", "Running", "Changes", "Context"]
        );

        let row = SessionRow {
            id: "ses_abc".into(),
            title: "Plan".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        assert_eq!(
            session_archive_intent(9, &row),
            Intent::ArchiveListed {
                revision: 9,
                session_id: "ses_abc".into(),
                archived: true,
            }
        );
        assert_eq!(
            session_remove_intent(9, &row),
            Intent::RemoveListed {
                revision: 9,
                session_id: "ses_abc".into(),
            }
        );

        let mut archived = row.clone();
        archived.archived = true;
        assert_eq!(
            session_archive_intent(9, &archived),
            Intent::ArchiveListed {
                revision: 9,
                session_id: "ses_abc".into(),
                archived: false,
            }
        );

        let mut removed = row;
        removed.archived = true;
        removed.removed = true;
        assert_eq!(
            session_archive_intent(9, &removed),
            Intent::ArchiveListed {
                revision: 9,
                session_id: "ses_abc".into(),
                archived: false,
            }
        );

        let policy = SessionPolicy {
            configured_modes: None,
            goal: None,
            goal_accepted: None,
            goal_request: None,
            revision: Some(3),
            permissions: "auto".into(),
            guardrails: "manual".into(),
            answers: "manual".into(),
            deferred: false,
            execution: ExecutionMode::Sandboxed,
        };
        assert!(autonomy_is_on(&policy));
        assert_eq!(autonomy_label(&policy), "Autonomy · Mixed");
        let mut uniform = policy.clone();
        uniform.permissions = "manual".into();
        assert_eq!(autonomy_label(&uniform), "Autonomy");
        uniform.answers = "unknown".into();
        assert_eq!(autonomy_label(&uniform), "Autonomy · Unknown");
        assert_eq!(next_autonomy_modes(&uniform), None);
        assert!(sandbox_is_on(&policy));
        assert_eq!(
            next_autonomy_modes(&policy),
            Some(AutonomyModes([
                Autonomy::Manual,
                Autonomy::Manual,
                Autonomy::Manual
            ]))
        );
        assert_eq!(next_execution_mode(&policy), ExecutionMode::FullAccess);
    }
}
