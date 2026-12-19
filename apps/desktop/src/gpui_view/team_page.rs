use super::{
    desk::{self, MONO, Status, Tone},
    *,
};
use crate::{
    presentation::ShellPalette,
    team,
    team_control::{ShellAction, Target},
    ui::Team,
    view::safe_text,
};
use gpui::{Entity, FontWeight, px};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct Selection {
    view: team::TeamView,
    ops: team::OpsState,
    blockers: bool,
    scope: Option<(u64, String)>,
    output: team::ShellOutputBuffer,
    message_drafts: BTreeMap<String, String>,
    message_delivery: BTreeMap<String, &'static str>,
    message_seq: u64,
}

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) jump: Option<usize>,
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
    pub(super) open_request: Option<Rc<dyn Fn(RequestKey)>>,
}

fn state_status(status: &str) -> Status {
    match status {
        "running" | "starting" => Status::Running,
        "waiting" => Status::Waiting,
        "failed" | "lost" => Status::Failed,
        "completed" => Status::Done,
        _ => Status::Quiet,
    }
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let col = || div().flex().flex_col().min_w_0().gap_2();
        let wide = window.viewport_size().width >= px(900.);
        let mut root = col()
            .id("team-view")
            .role(Role::Group)
            .aria_label(team::TITLE)
            .flex_1()
            .min_h_0()
            .gap_4()
            .pt_6();
        let master_id = self.state.chat.session.as_ref().map(|session| &session.id);
        let display_source = master_id.filter(|_| {
            matches!(
                self.state.connection.phase,
                ui::ConnectionPhase::Ready { .. } | ui::ConnectionPhase::Reconnecting
            )
        });
        let team_data = (self.state.page == ui::Page::Team)
            .then(|| crate::view::displayable_at(&self.state.team, &self.state.connection))
            .flatten()
            .filter(|(team, _)| Some(&team.session_id) == master_id);
        let data = team_data.map(|(team, _)| team);
        let actionable_revision = team_data.and_then(|(_, revision)| revision);
        let selection = display_source.map(|id| {
            window.use_keyed_state(SharedString::from(format!("team-{id}")), cx, |_, _| {
                Selection::default()
            })
        });
        let heading = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .pb_4()
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(desk::page_title("Team · Session family", "Team", palette).flex_none());
        let summary = div()
            .text_size(px(crate::presentation::tokens::LABEL.size))
            .line_height(px(16.))
            .text_color(rgb(palette.secondary_ink))
            .child(team::summary(data));
        let mut controls = div().flex().flex_wrap().gap_3().items_center();
        if let Some(selection) = &selection {
            let current_ops = selection.read(cx).ops.view;
            if current_ops == team::OpsView::Subagents {
                let current = selection.read(cx).view.layout;
                controls = controls.child(desk::segmented(
                    "team-layout",
                    team::Layout::ALL
                        .into_iter()
                        .map(|layout| {
                            let select = selection.clone();
                            let activate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                                select.update(cx, |state, cx| {
                                    state.view.layout = layout;
                                    cx.notify();
                                });
                            });
                            let key = match layout {
                                team::Layout::Table => "table",
                                team::Layout::Grid => "grid",
                            };
                            (key, layout.label().to_owned(), current == layout, activate)
                        })
                        .collect(),
                    32.,
                    palette,
                ));
            }
            if self.state.connection.revision().is_some() {
                let refresh = self.submit.clone();
                controls = controls.child(desk::pill(
                    "team-refresh".into(),
                    "Refresh Team",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || refresh(Intent::Refresh)),
                ));
            } else {
                controls = controls.child(
                    super::disabled_button(
                        "team-refresh".into(),
                        "Refresh Team",
                        "Refresh Team".into(),
                    )
                    .text_color(rgb(palette.secondary_ink)),
                );
            }
        }
        root = root.child(
            heading.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .justify_between()
                    .when(!wide, |line| line.w_full())
                    .child(summary)
                    .child(controls.flex_none()),
            ),
        );
        let (Some(_), Some(selection), Some(data)) = (display_source, selection, data) else {
            let (label, role) = match (&self.state.team, display_source) {
                (_, None) => ("Open a Session to see its Team.".into(), Role::Status),
                (Read::Loading, _) => ("Reading direct subagents…".into(), Role::Status),
                (Read::Failed(error), _) => (safe_text(error), Role::Alert),
                _ => ("Team activity unavailable.".into(), Role::Status),
            };
            return root.child(
                div()
                    .id("team-read-status")
                    .role(role)
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(label),
            );
        };

        let current_scope = (self.state.connection.generation, data.session_id.clone());
        selection.update(cx, |state, _| {
            if state.scope.as_ref() != Some(&current_scope) {
                state.scope = Some(current_scope);
                state.ops.reset_for_scope();
                state.output = team::ShellOutputBuffer::default();
                state.message_drafts.clear();
                state.message_delivery.clear();
            }
            if let Some(screen_id) = self.jump {
                let chosen = state
                    .view
                    .selected(data)
                    .map(|child| child.session_id.clone());
                state.ops.apply_jump(screen_id, data, chosen.as_deref());
            }
            if let Some((loaded_id, Read::Ready(page))) = &self.state.team_shell_output {
                state.output.merge_page(loaded_id, page);
            }
        });

        let data = Arc::new(data.clone());
        let ops_snapshot = selection.read(cx).ops.clone();
        let active_machine_id = self
            .state
            .connection
            .revision()
            .map(|rev| format!("conn-{rev}"));
        let active_machine_label = match &self.state.connection.phase {
            ui::ConnectionPhase::Ready { version, .. } => format!("This machine · v{version}"),
            ui::ConnectionPhase::Reconnecting => "This machine · reconnecting".to_owned(),
            _ => "This machine".to_owned(),
        };
        let projects: Vec<(String, String, BTreeSet<String>)> =
            crate::view::displayable_at(&self.state.projects, &self.state.connection)
                .map(|(groups, _)| {
                    groups
                        .iter()
                        .map(|group| {
                            let mut members = BTreeSet::new();
                            members.insert(group.master.session_id.clone());
                            for member in &group.members {
                                members.insert(member.session_id.clone());
                            }
                            (group.id.clone(), safe_text(&group.name), members)
                        })
                        .collect()
                })
                .unwrap_or_default();
        let project_sessions = ops_snapshot.filters.project_id.as_deref().and_then(|pid| {
            projects
                .iter()
                .find(|(id, _, _)| id == pid)
                .map(|(_, _, members)| members)
        });
        let (running_children, running_shells) = team::running_groups(&data, &ops_snapshot);
        let running_total = running_children.len() + running_shells.len();
        let visible_children = team::filter_children(
            &data,
            &ops_snapshot,
            project_sessions,
            active_machine_id.as_deref(),
        );
        let visible_shells = team::filter_shells(
            &data,
            &ops_snapshot,
            project_sessions,
            active_machine_id.as_deref(),
        );

        let nav_bar = desk::segmented(
            "team-ops-views",
            team::OpsView::ALL
                .into_iter()
                .map(|view| {
                    let count = match view {
                        team::OpsView::Tree => visible_children.len() + visible_shells.len(),
                        team::OpsView::Subagents => visible_children.len(),
                        team::OpsView::Shells => visible_shells.len(),
                        team::OpsView::Running => running_total,
                    };
                    let label = format!("{} · {count}", view.label());
                    let select = selection.clone();
                    let activate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                        select.update(cx, |state, cx| {
                            state.ops.view = view;
                            state.ops.detail = None;
                            state.ops.machine_menu_open = false;
                            cx.notify();
                        });
                    });
                    (view.key(), label, ops_snapshot.view == view, activate)
                })
                .collect(),
            32.,
            palette,
        );

        let machine_toggle = {
            let select = selection.clone();
            let menu_label = ops_snapshot
                .filters
                .machine_id
                .as_deref()
                .map(|_| active_machine_label.clone())
                .unwrap_or_else(|| "All machines".to_owned());
            desk::pill_with_context(
                "team-machine-filter-toggle".into(),
                &format!("Machine: {menu_label}"),
                if ops_snapshot.machine_menu_open {
                    Tone::Primary
                } else {
                    Tone::Quiet
                },
                30.,
                palette,
                Rc::new(move |cx| {
                    select.update(cx, |state, cx| {
                        state.ops.machine_menu_open = !state.ops.machine_menu_open;
                        cx.notify();
                    });
                }),
            )
            .aria_expanded(ops_snapshot.machine_menu_open)
        };

        let clear_filters = ops_snapshot.filters.is_active().then(|| {
            let select = selection.clone();
            desk::pill_with_context(
                "team-filters-clear".into(),
                "Clear filters",
                Tone::Quiet,
                30.,
                palette,
                Rc::new(move |cx| {
                    select.update(cx, |state, cx| {
                        state.ops.filters.clear();
                        cx.notify();
                    });
                }),
            )
        });

        let state_chips = (ops_snapshot.view != team::OpsView::Running).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .id("team-state-filter")
                .role(Role::Group)
                .aria_label("State filter")
                .children(team::StateFilter::ALL.into_iter().map(|filter| {
                    let select = selection.clone();
                    let active = ops_snapshot.filters.state == filter;
                    desk::pill_with_context(
                        format!("team-filter-state-{}", filter.key()),
                        filter.label(),
                        if active { Tone::Primary } else { Tone::Quiet },
                        28.,
                        palette,
                        Rc::new(move |cx| {
                            select.update(cx, |state, cx| {
                                state.ops.filters.state = filter;
                                cx.notify();
                            });
                        }),
                    )
                }))
        });

        let project_chips = (projects.len() > 1 || !projects.is_empty()).then(|| {
            let all_select = selection.clone();
            let all_active = ops_snapshot.filters.project_id.is_none();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .id("team-project-filter")
                .role(Role::Group)
                .aria_label("Project filter")
                .child(desk::pill_with_context(
                    "team-filter-project-all".into(),
                    "All projects",
                    if all_active {
                        Tone::Primary
                    } else {
                        Tone::Quiet
                    },
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        all_select.update(cx, |state, cx| {
                            state.ops.filters.project_id = None;
                            cx.notify();
                        });
                    }),
                ))
                .children(projects.iter().map(|(id, name, _)| {
                    let select = selection.clone();
                    let pid = id.clone();
                    let active = ops_snapshot.filters.project_id.as_deref() == Some(id.as_str());
                    desk::pill_with_context(
                        format!("team-filter-project-{id}"),
                        name,
                        if active { Tone::Primary } else { Tone::Quiet },
                        28.,
                        palette,
                        Rc::new(move |cx| {
                            select.update(cx, |state, cx| {
                                state.ops.filters.project_id = Some(pid.clone());
                                cx.notify();
                            });
                        }),
                    )
                }))
        });

        let machine_menu = ops_snapshot.machine_menu_open.then(|| {
            let all_select = selection.clone();
            let all_active = ops_snapshot.filters.machine_id.is_none();
            let mut menu = div()
                .id("team-machine-menu")
                .role(Role::Menu)
                .aria_label("Machine filter")
                .p_2()
                .flex()
                .flex_wrap()
                .gap_2()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome))
                .shadow(desk::raised(palette))
                .child(desk::pill_with_context(
                    "team-machine-option-all".into(),
                    "All machines",
                    if all_active {
                        Tone::Primary
                    } else {
                        Tone::Quiet
                    },
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        all_select.update(cx, |state, cx| {
                            state.ops.filters.machine_id = None;
                            state.ops.machine_menu_open = false;
                            cx.notify();
                        });
                    }),
                ));
            if let Some(mid) = active_machine_id.clone() {
                let select = selection.clone();
                let active = ops_snapshot.filters.machine_id.as_deref() == Some(mid.as_str());
                menu = menu.child(desk::pill_with_context(
                    "team-machine-option-active".into(),
                    &active_machine_label,
                    if active { Tone::Primary } else { Tone::Quiet },
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        select.update(cx, |state, cx| {
                            state.ops.filters.machine_id = Some(mid.clone());
                            state.ops.machine_menu_open = false;
                            cx.notify();
                        });
                    }),
                ));
            }
            menu
        });

        let undo_bar = actionable_revision
            .and_then(|rev| {
                ops_snapshot
                    .latest_undo(&data.session_id, rev)
                    .map(|group| (rev, group.label.clone()))
            })
            .map(|(rev, label)| {
                let select = selection.clone();
                let master_id = data.session_id.clone();
                div()
                    .id("team-ops-undo")
                    .role(Role::Status)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.chrome))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.ink))
                            .child(format!("Removed {}", safe_text(&label))),
                    )
                    .child(desk::pill_with_context(
                        "team-ops-undo-button".into(),
                        "Undo",
                        Tone::Quiet,
                        28.,
                        palette,
                        {
                            let send = self.submit.clone();
                            Rc::new(move |cx| {
                                let mut restored_shells = Vec::new();
                                select.update(cx, |state, cx| {
                                    if let Some(group) = state.ops.restore_last(&master_id, rev) {
                                        restored_shells = group.shell_ids;
                                    }
                                    cx.notify();
                                });
                                for shell_id in restored_shells {
                                    send(Intent::TeamShellControl {
                                        revision: rev,
                                        master_id: master_id.clone(),
                                        shell_id,
                                        action: ShellAction::Restore,
                                        expected_pid: None,
                                    });
                                }
                            })
                        },
                    ))
            });

        root = root
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(nav_bar)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(machine_toggle)
                            .children(clear_filters),
                    ),
            )
            .children(machine_menu)
            .children(state_chips)
            .children(project_chips)
            .children(undo_bar);

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let master_title = self
            .state
            .chat
            .session
            .as_ref()
            .map(|session| safe_text(&session.title));

        if let Some((detail_kind, detail_id)) = ops_snapshot.detail.clone() {
            let message_focus = match (&detail_kind, detail_id.as_deref()) {
                (team::OpsDetail::Agent, Some(cid)) => Some(
                    window
                        .use_keyed_state(
                            SharedString::from(format!("team-msg-focus-{cid}")),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone(),
                ),
                _ => None,
            };
            let output_snapshot = selection.read(cx).output.clone();
            let draft_snapshot = detail_id
                .as_deref()
                .and_then(|cid| selection.read(cx).message_drafts.get(cid).cloned())
                .unwrap_or_default();
            let delivery_snapshot = detail_id
                .as_deref()
                .and_then(|cid| selection.read(cx).message_delivery.get(cid).copied())
                .unwrap_or("steer");
            let detail_view = match detail_kind {
                team::OpsDetail::Agent => render_agent_detail(
                    &data,
                    detail_id.as_deref(),
                    master_title.as_deref(),
                    actionable_revision,
                    &self.state,
                    &selection,
                    &self.submit,
                    self.open_request.as_ref(),
                    message_focus,
                    &draft_snapshot,
                    delivery_snapshot,
                    now,
                    palette,
                ),
                team::OpsDetail::Shell => render_shell_detail(
                    &data,
                    detail_id.as_deref(),
                    master_title.as_deref(),
                    actionable_revision,
                    &self.state,
                    &output_snapshot,
                    &selection,
                    &self.submit,
                    palette,
                )
                .into_any_element(),
            };
            return root.child(
                div()
                    .id("team-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(detail_view),
            );
        }

        match ops_snapshot.view {
            team::OpsView::Tree => {
                let tree = team::build_team_tree(
                    &data,
                    &ops_snapshot,
                    project_sessions,
                    active_machine_id.as_deref(),
                );
                let view = render_tree_view(
                    &data,
                    &tree,
                    master_title.as_deref(),
                    actionable_revision,
                    &self.state,
                    &selection,
                    &self.submit,
                    now,
                    palette,
                );
                return root.child(
                    div()
                        .id("team-tree-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(view),
                );
            }
            team::OpsView::Shells => {
                let view = render_shells_view(
                    &data,
                    &visible_shells,
                    master_title.as_deref(),
                    actionable_revision,
                    &self.state,
                    &selection,
                    &self.submit,
                    palette,
                );
                return root.child(
                    div()
                        .id("team-shells-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(view),
                );
            }
            team::OpsView::Running => {
                let view = render_running_view(
                    &data,
                    &running_children,
                    &running_shells,
                    master_title.as_deref(),
                    actionable_revision,
                    &self.state,
                    &selection,
                    &self.submit,
                    now,
                    palette,
                );
                return root.child(
                    div()
                        .id("team-running-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(view),
                );
            }
            team::OpsView::Subagents => {}
        }

        let state = selection.read(cx);
        let selected = state.view.selected(&data).filter(|child| {
            visible_children
                .iter()
                .any(|c| c.session_id == child.session_id)
        });
        let mut roster = col()
            .id("team-roster")
            .debug_selector(|| "team-roster".into())
            .role(Role::Group)
            .aria_label("Direct subagents")
            .gap_3();
        if let Some(master) = master_id {
            let session = self.state.chat.session.as_ref();
            let (label, status) = match session {
                Some(row) if row.waiting => ("waiting", Status::Waiting),
                Some(row) if row.running => ("running", Status::Running),
                _ => ("idle", Status::Quiet),
            };
            roster = roster
                .child(desk::stat_label("MASTER SESSION", palette))
                .child(master_card(master, session, label, status, palette));
        }
        let blockers: Vec<&ui::TeamChild> = team::blockers(&data)
            .into_iter()
            .filter(|child| !ops_snapshot.removed_tasks.contains(&child.session_id))
            .collect();
        let show_blockers = state.blockers;
        let toggle = selection.clone();
        let label = team::blockers_label(blockers.len());
        roster = roster.child(
            div().flex().child(
                button(
                    "team-blockers".into(),
                    &label,
                    label.clone(),
                    None,
                    palette,
                    move |cx| {
                        toggle.update(cx, |state, cx| {
                            state.blockers = !state.blockers;
                            cx.notify();
                        });
                    },
                )
                .aria_expanded(show_blockers),
            ),
        );
        if show_blockers {
            if blockers.is_empty() {
                roster = roster.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(team::NO_BLOCKERS),
                );
            }
            for child in blockers {
                roster = roster.child(
                    desk::sheet_card(palette)
                        .gap_2()
                        .p_4()
                        .border_color(rgb(palette.warning_graphic))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(13.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(team::agent(child)))
                                .child(
                                    div()
                                        .ml_auto()
                                        .text_size(px(crate::presentation::tokens::LABEL.size))
                                        .text_color(rgb(palette.warning_ink))
                                        .child(team::state_label(&child.status)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(safe_text(team::blocker_text(child))),
                        )
                        .child(inspect(
                            "team-blocker",
                            child,
                            false,
                            &selection,
                            &data,
                            palette,
                        )),
                );
            }
        }
        if visible_children.is_empty() {
            roster = roster.child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(if ops_snapshot.filters.is_active() {
                        "No subagents match the current filters."
                    } else {
                        team::EMPTY
                    }),
            );
        } else if state.view.layout == team::Layout::Table {
            let mut header = div()
                .debug_selector(|| "team-table-columns".into())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .child(column(AGENT_WIDTH).child(desk::stat_label("Agent", palette)));
            for (key, label) in team::COLUMNS {
                header = header.child(
                    column_cell(key)
                        .debug_selector(move || format!("team-col-{key}"))
                        .child(desk::stat_label(label, palette)),
                );
            }
            let mut table = desk::sheet_card(palette)
                .overflow_hidden()
                .child(header.child(div().w(px(ACTION_WIDTH)).flex_none()));
            for (index, child) in visible_children.iter().copied().enumerate() {
                let current = selected == Some(child);
                let row = team::row(child, now);
                let id = child.session_id.clone();
                let cell = |key: &'static str, text: &str, mono: bool| {
                    let id = id.clone();
                    column_cell(key)
                        .debug_selector(move || format!("team-cell-{key}-{id}"))
                        .child(line(text, mono, palette))
                };
                let entry = gpui::ElementId::NamedInteger(
                    format!("team-enter-{}-{id}", data.session_id).into(),
                    index as u64,
                );
                table = table.child(crate::gpui_host::motion::row_in(
                    div()
                        .debug_selector({
                            let id = id.clone();
                            move || format!("team-child-{id}")
                        })
                        .flex()
                        .items_center()
                        .gap_3()
                        .pl(px(if current { 13. } else { 16. }))
                        .pr_4()
                        .py_2()
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .hover(move |row| row.bg(rgb(palette.hover)))
                        .when(current, |row| {
                            row.bg(rgb(palette.current))
                                .border_l(px(3.))
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .child(column(AGENT_WIDTH).child(inspect(
                            "team-row", child, current, &selection, &data, palette,
                        )))
                        .child(cell("assignment", &row.assignment, false))
                        .child(cell("model", &row.model, true))
                        .child(cell("elapsed", &row.elapsed, true))
                        .child(cell("tokens", row.tokens.as_deref().unwrap_or("—"), true))
                        .child(
                            div()
                                .child(open_child(
                                    "team-row-open",
                                    "Open",
                                    child,
                                    &data,
                                    actionable_revision,
                                    &self.submit,
                                    palette,
                                ))
                                .w(px(ACTION_WIDTH))
                                .flex_none(),
                        ),
                    entry,
                    index,
                ));
            }
            roster = roster
                .child(desk::stat_label(
                    &format!(
                        "DIRECT CHILDREN · {}",
                        team::count(visible_children.len() as u64)
                    ),
                    palette,
                ))
                .child(
                    div()
                        .debug_selector(|| "team-children".into())
                        .ml(px(16.))
                        .pl(px(16.))
                        .border_l_1()
                        .border_color(rgb(palette.divider))
                        .child(table),
                );
        } else {
            let mut grid = div().flex().flex_wrap().gap_3();
            for child in visible_children.iter().copied() {
                let current = selected == Some(child);
                let row = team::row(child, now);
                let elapsed = match &row.tokens {
                    Some(tokens) => format!("{} · {tokens}", row.elapsed),
                    None => row.elapsed.clone(),
                };
                grid = grid.child(
                    desk::sheet_card(palette)
                        .w(px(260.))
                        .max_w_full()
                        .gap_2()
                        .p_4()
                        .when(current, |card| {
                            card.bg(rgb(palette.current))
                                .border_l(px(3.))
                                .border_color(rgb(palette.accent_graphic))
                        })
                        .child(inspect(
                            "team-card",
                            child,
                            current,
                            &selection,
                            &data,
                            palette,
                        ))
                        .child(line(&row.assignment, false, palette))
                        .child(line(&row.model, true, palette))
                        .when_some(row.effort, |card, effort| {
                            card.child(line(&effort, true, palette))
                        })
                        .child(line(&elapsed, true, palette))
                        .child(open_child(
                            "team-card-open",
                            "Open",
                            child,
                            &data,
                            actionable_revision,
                            &self.submit,
                            palette,
                        )),
                );
            }
            roster = roster.child(grid);
        }
        if data.paging == Read::Loading {
            roster = roster.child(
                div()
                    .id("team-paging-progress")
                    .role(Role::Status)
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Reading more subagents…"),
            );
        } else if let Some(cursor) = &data.next {
            if let Some(revision) = actionable_revision {
                let page = Intent::MoreTeam {
                    revision,
                    master_id: data.session_id.clone(),
                    cursor: cursor.clone(),
                };
                let submit = self.submit.clone();
                roster = roster.child(div().flex().child(desk::pill(
                    "team-more".into(),
                    "Load more subagents",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || submit(page.clone())),
                )));
            } else {
                roster = roster.child(
                    super::disabled_button(
                        "team-more".into(),
                        "Load more subagents",
                        "Load more subagents".into(),
                    )
                    .text_color(rgb(palette.secondary_ink)),
                );
            }
        }
        if let Read::Failed(error) = &data.paging {
            roster = roster.child(
                div()
                    .id("team-paging-error")
                    .role(Role::Alert)
                    .text_color(rgb(palette.danger_ink))
                    .child(safe_text(error)),
            );
        }
        if let Some(error) = &data.costs_error {
            roster = roster.child(
                div()
                    .id("team-costs-error")
                    .role(Role::Status)
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!(
                        "Child token costs could not be read. {}",
                        safe_text(error)
                    )),
            );
        }
        if !visible_shells.is_empty() {
            roster = roster.child(desk::stat_label("Session shells", palette));
            for shell in &visible_shells {
                let owner = safe_text(&team::shell_owner_label(
                    &data,
                    master_title.as_deref(),
                    &shell.owner_session_id,
                ));
                let location = safe_text(&shell.directory);
                let status = safe_text(&shell.status);
                let sid = shell.id.clone();
                let open_sel = selection.clone();
                roster = roster.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(format!(
                                    "{} · {status} · {owner} · {location}",
                                    safe_text(&shell.id)
                                )),
                        )
                        .child(desk::pill_with_context(
                            format!("team-open-shell-{}", shell.id),
                            "Output",
                            Tone::Quiet,
                            26.,
                            palette,
                            Rc::new(move |cx| {
                                open_sel.update(cx, |state, cx| {
                                    state.ops.view = team::OpsView::Shells;
                                    state.ops.detail =
                                        Some((team::OpsDetail::Shell, Some(sid.clone())));
                                    cx.notify();
                                });
                            }),
                        ))
                        .children(control(
                            format!("team-kill-shell-{}", shell.id),
                            "Kill shell",
                            Target::Shell(shell.id.clone()),
                            &data,
                            actionable_revision,
                            &self.state,
                            &self.submit,
                            palette,
                        )),
                );
            }
        }
        if data.unattributed_shells > 0 {
            roster = roster.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!(
                        "{} shells do not report an owning Session.",
                        team::count(data.unattributed_shells as u64)
                    )),
            );
        }
        let mut inspector = col()
            .id("team-inspector")
            .debug_selector(|| "team-inspector".into())
            .role(Role::Group)
            .aria_label("Selected child")
            .gap_3()
            .px(px(24.))
            .py(px(20.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.chrome))
            .shadow(desk::raised(palette))
            .when(wide, |pane| {
                pane.w(px(320.))
                    .flex_none()
                    .self_start()
                    .max_h_full()
                    .overflow_y_scroll()
            });
        if let Some(child) = selected {
            let id = child.session_id.clone();
            let detail_sel = selection.clone();
            let detail_id = id.clone();
            inspector = inspector.child(
                div()
                    .debug_selector(|| format!("team-selected-{id}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(crate::presentation::tokens::LABEL.size))
                            .text_color(rgb(palette.tertiary_ink))
                            .child("SELECTED CHILD"),
                    )
                    .child(desk::pill_with_context(
                        format!("team-open-detail-{id}"),
                        "Full detail",
                        Tone::Quiet,
                        26.,
                        palette,
                        Rc::new(move |cx| {
                            detail_sel.update(cx, |state, cx| {
                                state.ops.detail =
                                    Some((team::OpsDetail::Agent, Some(detail_id.clone())));
                                cx.notify();
                            });
                        }),
                    )),
            );
            for (label, value) in team::detail(master_title.as_deref(), child, now) {
                inspector = inspector.child(
                    col()
                        .gap_0p5()
                        .child(desk::stat_label(label, palette))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(&value)),
                        ),
                );
            }
            if let Some(revision) = actionable_revision
                && let Some(open) = self.open_request
                && !crate::view::child_answer_blocked(&self.state)
                && let Some(question) =
                    crate::view::visible(&self.state.chat.requests, Some(revision)).and_then(
                        |items| {
                            items.iter().find(|item| {
                                item.owner_session_id == child.session_id
                                    && matches!(&item.kind, ui::RequestKind::ChildQuestion { parent_id } if parent_id == &data.session_id)
                            })
                        },
                    )
            {
                let key = RequestKey::new(revision, question);
                inspector = inspector.child(div().flex().child(desk::pill(
                    format!("team-answer-{}", child.session_id),
                    "Answer question",
                    Tone::Primary,
                    32.,
                    palette,
                    Rc::new(move || open(key.clone())),
                )));
            }
            inspector = inspector
                .child(div().flex().flex_wrap().gap_2().child(open_child(
                    "team-open-selected",
                    team::OPEN_CHILD,
                    child,
                    &data,
                    actionable_revision,
                    &self.submit,
                    palette,
                )))
                .children(control(
                    format!("team-cancel-{}", child.session_id),
                    "Cancel subagent",
                    Target::Subagent(child.session_id.clone()),
                    &data,
                    actionable_revision,
                    &self.state,
                    &self.submit,
                    palette,
                ));
        } else {
            inspector = inspector.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(team::NO_SELECTION),
            );
        }
        let body = div()
            .id("team-content")
            .debug_selector(|| "team-content".into())
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_4();
        let body = if wide {
            body.child(
                roster
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(state.view.layout == team::Layout::Grid, |rail| {
                        rail.flex_none().w(px(292.)).p_2().bg(rgb(palette.chrome))
                    })
                    .when(state.view.layout == team::Layout::Table, |rail| {
                        rail.flex_1()
                    }),
            )
        } else {
            body.flex_col()
                .overflow_y_scroll()
                .child(roster.flex_none())
        };
        root.child(if wide && state.view.layout == team::Layout::Grid {
            body.child(
                inspector
                    .flex_1()
                    .min_w_0()
                    .w_auto()
                    .self_stretch()
                    .bg(rgb(palette.sheet)),
            )
        } else {
            body.child(inspector)
        })
    }
}

fn master_card(
    master: &str,
    session: Option<&ui::SessionRow>,
    label: &str,
    status: Status,
    palette: ShellPalette,
) -> Div {
    desk::sheet_card(palette)
        .debug_selector(|| "team-master-row".into())
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(desk::SERIF)
                .text_size(px(20.))
                .line_height(px(28.))
                .text_color(rgb(palette.ink))
                .child(safe_text(
                    session.map_or(master, |session| session.title.as_str()),
                )),
        )
        .child(
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(palette.tertiary_ink))
                .child(safe_text(master)),
        )
        .child(
            desk::status_chip(master, label, status, palette).debug_selector({
                let id = format!("team-chip-{master}");
                move || id
            }),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_tree_view(
    data: &Arc<Team>,
    tree: &team::TeamTree<'_>,
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    now: u64,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut col = div()
        .id("team-ops-tree")
        .role(Role::Group)
        .aria_label("Team tree")
        .flex()
        .flex_col()
        .gap_3();
    let session = state.chat.session.as_ref();
    let (m_label, m_status) = match session {
        Some(row) if row.waiting => ("waiting", Status::Waiting),
        Some(row) if row.running => ("running", Status::Running),
        _ => ("idle", Status::Quiet),
    };
    col = col.child(master_card(
        &data.session_id,
        session,
        m_label,
        m_status,
        palette,
    ));
    if tree.nodes.is_empty() && tree.root_shells.is_empty() {
        return col.child(
            div()
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("No team tasks or shells match the current filters."),
        );
    }
    let mut branch = div()
        .ml(px(16.))
        .pl(px(16.))
        .border_l_1()
        .border_color(rgb(palette.divider))
        .flex()
        .flex_col()
        .gap_3();
    for (child, shells) in &tree.nodes {
        let sel = selection.clone();
        let cid = child.session_id.clone();
        let mut node = desk::sheet_card(palette)
            .p_3()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(safe_text(team::agent(child))),
                            )
                            .child(line(
                                &format!(
                                    "{} · {} · {}",
                                    child.title,
                                    team::model(child),
                                    team::elapsed(child, now)
                                ),
                                false,
                                palette,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(desk::status_chip(
                                &child.session_id,
                                &team::state_label(&child.status).to_lowercase(),
                                state_status(&child.status),
                                palette,
                            ))
                            .child(desk::pill_with_context(
                                format!("tree-agent-detail-{}", child.session_id),
                                "Detail",
                                Tone::Quiet,
                                28.,
                                palette,
                                Rc::new(move |cx| {
                                    sel.update(cx, |s, cx| {
                                        s.ops.view = team::OpsView::Subagents;
                                        s.ops.detail =
                                            Some((team::OpsDetail::Agent, Some(cid.clone())));
                                        cx.notify();
                                    });
                                }),
                            ))
                            .child(open_child(
                                "tree-agent-open",
                                "Open",
                                child,
                                data,
                                revision,
                                submit,
                                palette,
                            )),
                    ),
            )
            .children(control(
                format!("tree-cancel-{}", child.session_id),
                "Stop",
                Target::Subagent(child.session_id.clone()),
                data,
                revision,
                state,
                submit,
                palette,
            ));
        if !shells.is_empty() {
            let mut sub_shells = div()
                .ml(px(14.))
                .pl(px(14.))
                .border_l_1()
                .border_color(rgb(palette.divider))
                .flex()
                .flex_col()
                .gap_2();
            for shell in shells {
                sub_shells = sub_shells.child(shell_row_card(
                    shell,
                    data,
                    master_title,
                    revision,
                    state,
                    selection,
                    submit,
                    palette,
                ));
            }
            node = node.child(sub_shells);
        }
        branch = branch.child(node);
    }
    if !tree.root_shells.is_empty() {
        branch = branch.child(desk::stat_label("Independent shells", palette));
        for shell in &tree.root_shells {
            branch = branch.child(shell_row_card(
                shell,
                data,
                master_title,
                revision,
                state,
                selection,
                submit,
                palette,
            ));
        }
    }
    col.child(branch)
}

fn shell_records_for(state: &ui::State) -> &[team::ShellRecord] {
    crate::view::displayable_at(&state.team_shell_records, &state.connection)
        .map(|(records, _)| records.as_slice())
        .unwrap_or(&[])
}

fn shell_action_buttons(
    id_prefix: &str,
    shell: &ui::TeamShell,
    data: &Arc<Team>,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Vec<AnyElement> {
    let Some(rev) = revision else {
        return Vec::new();
    };
    let mut buttons = Vec::new();
    if crate::team_control::shell_action_allowed(
        &shell.status,
        ShellAction::Stop,
        shell.pid,
        shell.pid,
    ) {
        let send = submit.clone();
        let master = data.session_id.clone();
        let sid = shell.id.clone();
        let pid = shell.pid;
        buttons.push(
            desk::pill(
                format!("{id_prefix}-stop-{}", shell.id),
                "Stop",
                Tone::Danger,
                26.,
                palette,
                Rc::new(move || {
                    send(Intent::TeamShellControl {
                        revision: rev,
                        master_id: master.clone(),
                        shell_id: sid.clone(),
                        action: ShellAction::Stop,
                        expected_pid: pid,
                    });
                }),
            )
            .into_any_element(),
        );
    }
    if crate::team_control::shell_action_allowed(
        &shell.status,
        ShellAction::Restart,
        shell.pid,
        shell.pid,
    ) {
        let send = submit.clone();
        let master = data.session_id.clone();
        let sid = shell.id.clone();
        let pid = shell.pid;
        buttons.push(
            desk::pill(
                format!("{id_prefix}-restart-{}", shell.id),
                "Restart",
                Tone::Primary,
                26.,
                palette,
                Rc::new(move || {
                    send(Intent::TeamShellControl {
                        revision: rev,
                        master_id: master.clone(),
                        shell_id: sid.clone(),
                        action: ShellAction::Restart,
                        expected_pid: pid,
                    });
                }),
            )
            .into_any_element(),
        );
    }
    if crate::team_control::shell_action_allowed(
        &shell.status,
        ShellAction::Remove,
        shell.pid,
        shell.pid,
    ) {
        let send = submit.clone();
        let master = data.session_id.clone();
        let sid = shell.id.clone();
        let pid = shell.pid;
        buttons.push(
            desk::pill(
                format!("{id_prefix}-remove-{}", shell.id),
                "Remove",
                Tone::Quiet,
                26.,
                palette,
                Rc::new(move || {
                    send(Intent::TeamShellControl {
                        revision: rev,
                        master_id: master.clone(),
                        shell_id: sid.clone(),
                        action: ShellAction::Remove,
                        expected_pid: pid,
                    });
                }),
            )
            .into_any_element(),
        );
    }
    buttons
}

#[allow(clippy::too_many_arguments)]
fn shell_row_card(
    shell: &ui::TeamShell,
    data: &Arc<Team>,
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Div {
    let record = team::shell_record_for(shell_records_for(state), &shell.id);
    let owner = safe_text(&team::shell_owner_label(
        data,
        master_title,
        &shell.owner_session_id,
    ));
    let pid_text = shell
        .pid
        .map(|pid| format!(" · PID {pid}"))
        .unwrap_or_default();
    let exit_text = record
        .and_then(|rec| rec.exit)
        .map(|exit| format!(" · Exit {exit}"))
        .unwrap_or_default();
    let shell_bin = record
        .and_then(|rec| rec.shell.as_deref())
        .map(|bin| format!(" · {}", safe_text(bin)))
        .unwrap_or_default();
    let command_text = record
        .map(|rec| safe_text(&rec.command))
        .filter(|cmd| !cmd.trim().is_empty())
        .unwrap_or_else(|| safe_text(&shell.id));
    let sel = selection.clone();
    let sid = shell.id.clone();
    desk::sheet_card(palette)
        .p_3()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .truncate()
                                .child(command_text),
                        )
                        .child(line(
                            &format!("{} · {owner}{shell_bin}{pid_text}{exit_text}", shell.id),
                            true,
                            palette,
                        ))
                        .child(line(&shell.directory, true, palette)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(desk::status_chip(
                            &shell.id,
                            &shell.status,
                            state_status(&shell.status),
                            palette,
                        ))
                        .child(desk::pill_with_context(
                            format!("shell-open-output-{}", shell.id),
                            "Output",
                            Tone::Quiet,
                            26.,
                            palette,
                            Rc::new(move |cx| {
                                sel.update(cx, |s, cx| {
                                    s.ops.view = team::OpsView::Shells;
                                    s.ops.detail =
                                        Some((team::OpsDetail::Shell, Some(sid.clone())));
                                    cx.notify();
                                });
                            }),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(shell_action_buttons(
                    "shell", shell, data, revision, submit, palette,
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_shells_view(
    data: &Arc<Team>,
    shells: &[&ui::TeamShell],
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut col = div()
        .id("team-ops-shells")
        .role(Role::Group)
        .aria_label("Shells")
        .flex()
        .flex_col()
        .gap_3();
    if shells.is_empty() {
        col = col.child(
            div()
                .text_size(px(14.))
                .text_color(rgb(palette.secondary_ink))
                .child(if data.shells.is_empty() {
                    "No shells reported for this family."
                } else {
                    "No shells match the current filters."
                }),
        );
    } else {
        for shell in shells {
            col = col.child(shell_row_card(
                shell,
                data,
                master_title,
                revision,
                state,
                selection,
                submit,
                palette,
            ));
        }
    }
    if data.unattributed_shells > 0 {
        col = col.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(format!(
                    "{} shells do not report an owning Session.",
                    team::count(data.unattributed_shells as u64)
                )),
        );
    }
    col
}

#[allow(clippy::too_many_arguments)]
fn render_running_view(
    data: &Arc<Team>,
    children: &[&ui::TeamChild],
    shells: &[&ui::TeamShell],
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    now: u64,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut col = div()
        .id("team-ops-running")
        .role(Role::Group)
        .aria_label("Running tasks")
        .flex()
        .flex_col()
        .gap_4();
    if children.is_empty() && shells.is_empty() {
        return col.child(
            div()
                .text_size(px(14.))
                .text_color(rgb(palette.secondary_ink))
                .child("Nothing is running right now."),
        );
    }
    col = col.child(desk::stat_label(
        &format!("Active subagents · {}", children.len()),
        palette,
    ));
    if children.is_empty() {
        col = col.child(line("No active subagents.", false, palette));
    } else {
        for child in children {
            let sel = selection.clone();
            let cid = child.session_id.clone();
            col = col.child(
                desk::sheet_card(palette)
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.ink))
                                            .child(safe_text(team::agent(child))),
                                    )
                                    .child(line(
                                        &format!("{} · {}", child.title, team::elapsed(child, now)),
                                        false,
                                        palette,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(desk::pill_with_context(
                                        format!("running-agent-detail-{}", child.session_id),
                                        "Detail",
                                        Tone::Quiet,
                                        26.,
                                        palette,
                                        Rc::new(move |cx| {
                                            sel.update(cx, |s, cx| {
                                                s.ops.view = team::OpsView::Subagents;
                                                s.ops.detail = Some((
                                                    team::OpsDetail::Agent,
                                                    Some(cid.clone()),
                                                ));
                                                cx.notify();
                                            });
                                        }),
                                    ))
                                    .child(open_child(
                                        "running-agent-open",
                                        "Open",
                                        child,
                                        data,
                                        revision,
                                        submit,
                                        palette,
                                    )),
                            ),
                    )
                    .children(control(
                        format!("running-cancel-{}", child.session_id),
                        "Stop",
                        Target::Subagent(child.session_id.clone()),
                        data,
                        revision,
                        state,
                        submit,
                        palette,
                    )),
            );
        }
    }
    col = col.child(desk::stat_label(
        &format!("Running shells · {}", shells.len()),
        palette,
    ));
    if shells.is_empty() {
        col = col.child(line("No running shells.", false, palette));
    } else {
        for shell in shells {
            col = col.child(shell_row_card(
                shell,
                data,
                master_title,
                revision,
                state,
                selection,
                submit,
                palette,
            ));
        }
    }
    col
}

#[allow(clippy::too_many_arguments)]
fn render_agent_detail(
    data: &Arc<Team>,
    agent_id: Option<&str>,
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    open_request: Option<&Rc<dyn Fn(RequestKey)>>,
    message_focus: Option<FocusHandle>,
    draft_text: &str,
    delivery_mode: &'static str,
    now: u64,
    palette: ShellPalette,
) -> AnyElement {
    let back_sel = selection.clone();
    let back = desk::pill_with_context(
        "team-agent-back".into(),
        "Back to Subagents",
        Tone::Quiet,
        30.,
        palette,
        Rc::new(move |cx| {
            back_sel.update(cx, |s, cx| {
                s.ops.detail = None;
                cx.notify();
            });
        }),
    );
    let Some(child) =
        agent_id.and_then(|id| data.children.iter().find(|child| child.session_id == id))
    else {
        return div()
            .id("team-agent-detail-empty")
            .role(Role::Status)
            .flex()
            .flex_col()
            .gap_3()
            .child(back)
            .child(line("No subagent selected", false, palette))
            .into_any_element();
    };
    let linked_shells: Vec<&ui::TeamShell> = data
        .shells
        .iter()
        .filter(|shell| shell.owner_session_id == child.session_id)
        .collect();
    let (subtree_tasks, subtree_shells) = team::collect_owned_subtree(data, &child.session_id);
    let stop_subtree = revision.map(|rev| {
        let send = submit.clone();
        let master = data.session_id.clone();
        let shell_pids: Vec<(String, Option<u64>)> = subtree_shells
            .iter()
            .filter_map(|sid| {
                data.shells
                    .iter()
                    .find(|s| &s.id == sid && team::is_shell_running(&s.status))
                    .map(|s| (s.id.clone(), s.pid))
            })
            .collect();
        desk::pill(
            format!("team-stop-subtree-{}", child.session_id),
            "Stop subtree",
            Tone::Danger,
            30.,
            palette,
            Rc::new(move || {
                for (sid, pid) in &shell_pids {
                    send(Intent::TeamShellControl {
                        revision: rev,
                        master_id: master.clone(),
                        shell_id: sid.clone(),
                        action: ShellAction::Stop,
                        expected_pid: *pid,
                    });
                }
                for cid in &subtree_tasks {
                    send(Intent::TeamControl {
                        revision: rev,
                        master_id: master.clone(),
                        target: Target::Subagent(cid.clone()),
                    });
                }
            }),
        )
    });
    let resume_agent = (!team::is_child_active(&child.status))
        .then_some(revision)
        .flatten()
        .map(|rev| {
            let send = submit.clone();
            let master = data.session_id.clone();
            let cid = child.session_id.clone();
            desk::pill(
                format!("team-resume-agent-{}", child.session_id),
                "Restart",
                Tone::Primary,
                30.,
                palette,
                Rc::new(move || {
                    send(Intent::SubagentResume {
                        revision: rev,
                        master_id: master.clone(),
                        child_id: cid.clone(),
                    });
                }),
            )
        });
    let remove_agent = revision.map(|rev| {
        let sel = selection.clone();
        let master = data.session_id.clone();
        let cid = child.session_id.clone();
        let label = child.title.clone();
        desk::pill_with_context(
            format!("team-remove-agent-{}", child.session_id),
            "Remove",
            Tone::Quiet,
            30.,
            palette,
            Rc::new(move |cx| {
                sel.update(cx, |s, cx| {
                    s.ops.remove_group(team::RemovedGroup {
                        label: label.clone(),
                        master_id: master.clone(),
                        revision: rev,
                        task_ids: vec![cid.clone()],
                        shell_ids: Vec::new(),
                    });
                    s.ops.detail = None;
                    cx.notify();
                });
            }),
        )
    });
    let mut card = desk::sheet_card(palette).p_5().gap_3();
    card = card.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(back)
            .child(desk::status_chip(
                &child.session_id,
                &team::state_label(&child.status).to_lowercase(),
                state_status(&child.status),
                palette,
            )),
    );
    for (label, value) in team::detail(master_title, child, now) {
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(desk::stat_label(label, palette))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(rgb(palette.ink))
                        .child(safe_text(&value)),
                ),
        );
    }
    if let Some(rev) = revision
        && let Some(open) = open_request
        && !crate::view::child_answer_blocked(state)
        && let Some(question) = crate::view::visible(&state.chat.requests, Some(rev)).and_then(
            |items| {
                items.iter().find(|item| {
                    item.owner_session_id == child.session_id
                        && matches!(&item.kind, ui::RequestKind::ChildQuestion { parent_id } if parent_id == &data.session_id)
                })
            },
        )
    {
        let key = RequestKey::new(rev, question);
        let open = open.clone();
        card = card.child(desk::pill(
            format!("team-detail-answer-{}", child.session_id),
            "Answer question",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move || open(key.clone())),
        ));
    }
    card = card
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(open_child(
                    "team-detail-open",
                    team::OPEN_CHILD,
                    child,
                    data,
                    revision,
                    submit,
                    palette,
                ))
                .children(resume_agent)
                .children(stop_subtree)
                .children(remove_agent),
        )
        .children(control(
            format!("team-detail-cancel-{}", child.session_id),
            "Cancel subagent",
            Target::Subagent(child.session_id.clone()),
            data,
            revision,
            state,
            submit,
            palette,
        ));
    if let Some(rev) = revision
        && team::is_child_active(&child.status)
        && let Some(focus) = message_focus
    {
        let cid_key = child.session_id.clone();
        let cid_enter = child.session_id.clone();
        let cid_send = child.session_id.clone();
        let master_enter = data.session_id.clone();
        let master_send = data.session_id.clone();
        let sel_key = selection.clone();
        let sel_send = selection.clone();
        let send_enter = submit.clone();
        let send_btn = submit.clone();
        let focus_click = focus.clone();
        let can_send = !draft_text.trim().is_empty();
        let display_text = if draft_text.is_empty() {
            format!("Message {}…", safe_text(&child.title))
        } else {
            safe_text(draft_text)
        };
        let delivery_toggle = desk::segmented(
            &format!("team-agent-delivery-{}", child.session_id),
            ["steer", "queue"]
                .into_iter()
                .map(|mode| {
                    let sel = selection.clone();
                    let cid = child.session_id.clone();
                    let label = if mode == "steer" { "Steer" } else { "Queue" };
                    let activate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                        sel.update(cx, |s, cx| {
                            s.message_delivery.insert(cid.clone(), mode);
                            cx.notify();
                        });
                    });
                    (mode, label.to_owned(), delivery_mode == mode, activate)
                })
                .collect(),
            28.,
            palette,
        );
        card = card
            .child(desk::stat_label("Message subagent", palette))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(delivery_toggle)
                    .child(
                        div()
                            .id(format!("team-agent-message-input-{}", child.session_id))
                            .role(Role::TextInput)
                            .aria_label(format!("Message {}", safe_text(&child.title)))
                            .track_focus(&focus)
                            .flex_1()
                            .min_w(px(180.))
                            .min_h(px(32.))
                            .px_3()
                            .py_1()
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .bg(rgb(palette.recess))
                            .focus(move |style| style.border_color(rgb(palette.focus)))
                            .text_size(px(13.))
                            .text_color(rgb(if draft_text.is_empty() {
                                palette.tertiary_ink
                            } else {
                                palette.ink
                            }))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                                window.focus(&focus_click, cx);
                                cx.stop_propagation();
                            })
                            .on_key_down(move |event, _, cx| {
                                let key = event.keystroke.key.as_str();
                                let mods = event.keystroke.modifiers;
                                if key == "backspace" {
                                    sel_key.update(cx, |s, cx| {
                                        if let Some(buf) = s.message_drafts.get_mut(&cid_key) {
                                            buf.pop();
                                        }
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                    return;
                                }
                                if key == "enter" {
                                    let mut payload = None;
                                    sel_key.update(cx, |s, cx| {
                                        let text = s
                                            .message_drafts
                                            .get(&cid_enter)
                                            .map(|t| t.trim().to_owned())
                                            .unwrap_or_default();
                                        if text.is_empty() {
                                            return;
                                        }
                                        s.message_seq = s.message_seq.wrapping_add(1);
                                        let delivery = s
                                            .message_delivery
                                            .get(&cid_enter)
                                            .copied()
                                            .unwrap_or("steer")
                                            .to_owned();
                                        let message_id =
                                            team::subagent_message_id(&cid_enter, s.message_seq);
                                        s.message_drafts.remove(&cid_enter);
                                        payload = Some((message_id, text, delivery));
                                        cx.notify();
                                    });
                                    if let Some((message_id, text, delivery)) = payload {
                                        send_enter(Intent::SubagentMessage {
                                            revision: rev,
                                            master_id: master_enter.clone(),
                                            child_id: cid_enter.clone(),
                                            message_id,
                                            text,
                                            delivery,
                                        });
                                    }
                                    cx.stop_propagation();
                                    return;
                                }
                                if !mods.control
                                    && !mods.platform
                                    && !mods.alt
                                    && let Some(ch) = event
                                        .keystroke
                                        .key_char
                                        .as_deref()
                                        .filter(|c| !c.is_empty())
                                {
                                    sel_key.update(cx, |s, cx| {
                                        let buf =
                                            s.message_drafts.entry(cid_key.clone()).or_default();
                                        if buf.len() < 4096 {
                                            buf.push_str(ch);
                                        }
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                }
                            })
                            .child(display_text),
                    )
                    .child(desk::pill_with_context(
                        format!("team-agent-message-send-{}", child.session_id),
                        "Send",
                        if can_send { Tone::Primary } else { Tone::Quiet },
                        30.,
                        palette,
                        Rc::new(move |cx| {
                            let mut payload = None;
                            sel_send.update(cx, |s, cx| {
                                let text = s
                                    .message_drafts
                                    .get(&cid_send)
                                    .map(|t| t.trim().to_owned())
                                    .unwrap_or_default();
                                if text.is_empty() {
                                    return;
                                }
                                s.message_seq = s.message_seq.wrapping_add(1);
                                let delivery = s
                                    .message_delivery
                                    .get(&cid_send)
                                    .copied()
                                    .unwrap_or("steer")
                                    .to_owned();
                                let message_id =
                                    team::subagent_message_id(&cid_send, s.message_seq);
                                s.message_drafts.remove(&cid_send);
                                payload = Some((message_id, text, delivery));
                                cx.notify();
                            });
                            if let Some((message_id, text, delivery)) = payload {
                                send_btn(Intent::SubagentMessage {
                                    revision: rev,
                                    master_id: master_send.clone(),
                                    child_id: cid_send.clone(),
                                    message_id,
                                    text,
                                    delivery,
                                });
                            }
                        }),
                    )),
            );
    }
    if !linked_shells.is_empty() {
        card = card.child(desk::stat_label("Linked shells", palette));
        for shell in linked_shells {
            card = card.child(shell_row_card(
                shell,
                data,
                master_title,
                revision,
                state,
                selection,
                submit,
                palette,
            ));
        }
    }
    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_shell_detail(
    data: &Arc<Team>,
    shell_id: Option<&str>,
    master_title: Option<&str>,
    revision: Option<u64>,
    state: &ui::State,
    output_buffer: &team::ShellOutputBuffer,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let back_sel = selection.clone();
    let back = desk::pill_with_context(
        "team-shell-back".into(),
        "Back to Shells",
        Tone::Quiet,
        30.,
        palette,
        Rc::new(move |cx| {
            back_sel.update(cx, |s, cx| {
                s.ops.detail = None;
                cx.notify();
            });
        }),
    );
    let Some(shell) = shell_id.and_then(|id| data.shells.iter().find(|shell| shell.id == id))
    else {
        return div()
            .id("team-shell-detail-empty")
            .role(Role::Status)
            .flex()
            .flex_col()
            .gap_3()
            .child(back)
            .child(line("No shell selected", false, palette));
    };
    let owner = safe_text(&team::shell_owner_label(
        data,
        master_title,
        &shell.owner_session_id,
    ));
    let owner_is_child = data
        .children
        .iter()
        .any(|c| c.session_id == shell.owner_session_id);
    let owner_btn = owner_is_child.then(|| {
        let sel = selection.clone();
        let owner_id = shell.owner_session_id.clone();
        desk::pill_with_context(
            format!("team-shell-open-owner-{}", shell.id),
            &format!("Open owner: {owner}"),
            Tone::Quiet,
            28.,
            palette,
            Rc::new(move |cx| {
                sel.update(cx, |s, cx| {
                    s.ops.view = team::OpsView::Subagents;
                    s.ops.detail = Some((team::OpsDetail::Agent, Some(owner_id.clone())));
                    cx.notify();
                });
            }),
        )
    });
    let record = team::shell_record_for(shell_records_for(state), &shell.id);
    let pid_text = shell
        .pid
        .map(|pid| pid.to_string())
        .unwrap_or_else(|| "Not reported".to_owned());
    let exit_text = record
        .and_then(|rec| rec.exit)
        .map(|exit| format!("Exit {exit}"));
    let shell_bin = record.and_then(|rec| rec.shell.as_deref()).map(safe_text);
    let command_text = record
        .map(|rec| safe_text(&rec.command))
        .filter(|cmd| !cmd.trim().is_empty())
        .unwrap_or_else(|| safe_text(&shell.id));
    let (output_loading, output_error, output_ready) = match &state.team_shell_output {
        Some((loaded_id, Read::Loading)) if loaded_id == &shell.id => (true, None, false),
        Some((loaded_id, Read::Failed(err))) if loaded_id == &shell.id => {
            (false, Some(safe_text(err)), false)
        }
        Some((loaded_id, Read::Ready(_))) if loaded_id == &shell.id => (false, None, true),
        _ => (false, None, false),
    };
    let has_buffer = output_buffer.shell_id == shell.id && output_buffer.initialized;
    let cursor = if has_buffer { output_buffer.cursor } else { 0 };
    let has_more = has_buffer && output_buffer.cursor < output_buffer.size;
    let load_btn = revision.map(|rev| {
        let send = submit.clone();
        let owner_id = shell.owner_session_id.clone();
        let sid = shell.id.clone();
        let label = if output_error.is_some() {
            "Retry output"
        } else if has_buffer {
            "Refresh output"
        } else {
            "Load output"
        };
        desk::pill(
            format!("team-shell-output-load-{}", shell.id),
            label,
            Tone::Quiet,
            28.,
            palette,
            Rc::new(move || {
                send(Intent::LoadTeamShellOutput {
                    revision: rev,
                    owner_id: owner_id.clone(),
                    shell_id: sid.clone(),
                    cursor,
                    limit: team::SHELL_OUTPUT_PAGE_LIMIT,
                });
            }),
        )
    });
    let more_btn = has_more.then_some(revision).flatten().map(|rev| {
        let send = submit.clone();
        let owner_id = shell.owner_session_id.clone();
        let sid = shell.id.clone();
        let next_cursor = output_buffer.cursor;
        desk::pill(
            format!("team-shell-output-more-{}", shell.id),
            "Load more output",
            Tone::Quiet,
            28.,
            palette,
            Rc::new(move || {
                send(Intent::LoadTeamShellOutput {
                    revision: rev,
                    owner_id: owner_id.clone(),
                    shell_id: sid.clone(),
                    cursor: next_cursor,
                    limit: team::SHELL_OUTPUT_PAGE_LIMIT,
                });
            }),
        )
    });
    let output_pane: AnyElement = if let Some(err) = output_error {
        div()
            .id("team-shell-output-error")
            .role(Role::Alert)
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .text_size(px(12.))
            .text_color(rgb(palette.danger_ink))
            .child(err)
            .into_any_element()
    } else if output_loading && !has_buffer {
        div()
            .id("team-shell-output-loading")
            .role(Role::Status)
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child("Loading output…")
            .into_any_element()
    } else if !has_buffer && !output_ready {
        div()
            .id("team-shell-output-idle")
            .role(Role::Status)
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child("Output not loaded yet.")
            .into_any_element()
    } else if has_buffer && output_buffer.text.is_empty() {
        div()
            .id("team-shell-output-empty")
            .role(Role::Status)
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child("No output reported.")
            .into_any_element()
    } else {
        div()
            .id("team-shell-output-pane")
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .font_family(MONO)
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(palette.ink))
            .child(safe_text(&output_buffer.text))
            .when(has_buffer && output_buffer.dropped_prefix, |pane| {
                pane.child(
                    div()
                        .pt_2()
                        .text_size(px(11.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("Earlier output trimmed to keep memory bounded."),
                )
            })
            .when(has_buffer && output_buffer.truncated, |pane| {
                pane.child(
                    div()
                        .pt_1()
                        .text_size(px(11.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("Output was truncated on the device."),
                )
            })
            .into_any_element()
    };
    desk::sheet_card(palette)
        .id("team-shell-detail")
        .role(Role::Group)
        .aria_label("Shell output")
        .p_5()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(back)
                .child(desk::status_chip(
                    &shell.id,
                    &shell.status,
                    state_status(&shell.status),
                    palette,
                )),
        )
        .child(desk::stat_label("Command", palette))
        .child(line(&command_text, true, palette))
        .child(desk::stat_label("Shell ID", palette))
        .child(line(&shell.id, true, palette))
        .child(desk::stat_label("Owner", palette))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(line(&owner, false, palette))
                .children(owner_btn),
        )
        .child(desk::stat_label("Working directory", palette))
        .child(line(&shell.directory, true, palette))
        .when_some(shell_bin, |card, bin| {
            card.child(desk::stat_label("Shell", palette))
                .child(line(&bin, true, palette))
        })
        .child(desk::stat_label("PID", palette))
        .child(line(&pid_text, true, palette))
        .when_some(exit_text, |card, exit| {
            card.child(desk::stat_label("Exit status", palette))
                .child(line(&exit, true, palette))
        })
        .child(desk::stat_label("Output", palette))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(load_btn)
                .children(more_btn),
        )
        .child(output_pane)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(shell_action_buttons(
                    "team-shell-detail",
                    shell,
                    data,
                    revision,
                    submit,
                    palette,
                )),
        )
}

const AGENT_WIDTH: f32 = 168.;
const ACTION_WIDTH: f32 = 64.;

fn column(width: f32) -> Div {
    div().flex_none().w(px(width)).min_w_0()
}

fn column_cell(key: &str) -> Div {
    match key {
        "assignment" => div().flex_1().min_w_0(),
        "model" => column(220.),
        "elapsed" => column(96.),
        _ => column(104.),
    }
}

fn line(text: &str, mono: bool, palette: ShellPalette) -> Div {
    desk::tabular(div())
        .min_w_0()
        .truncate()
        .text_size(px(if mono { 12. } else { 13. }))
        .line_height(px(18.))
        .when(mono, |cell| cell.font_family(MONO))
        .text_color(rgb(if mono {
            palette.secondary_ink
        } else {
            palette.ink
        }))
        .child(safe_text(text))
}

fn inspect(
    prefix: &str,
    child: &ui::TeamChild,
    selected: bool,
    selection: &Entity<Selection>,
    data: &Arc<Team>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let id = child.session_id.clone();
    let selection = selection.clone();
    let data = data.clone();
    let name = safe_text(team::agent(child));
    let status = team::state_label(&child.status);

    super::action_button_with_context(
        format!("{prefix}-{id}"),
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(name.clone()),
            )
            .child({
                let id = child.session_id.clone();
                desk::status_chip(
                    &id,
                    &status.to_lowercase(),
                    state_status(&child.status),
                    palette,
                )
                .debug_selector(move || format!("team-chip-{id}"))
            }),
        format!(
            "Inspect {}: {}",
            safe_text(team::agent(child)),
            safe_text(&child.title)
        ),
        Some(selected),
        Rc::new(move |cx| {
            selection.update(cx, |state, cx| {
                if state.view.select(&data, &id) {
                    cx.notify();
                }
            });
        }),
    )
    .debug_selector(|| format!("{prefix}-{}", child.session_id))
    .p_0()
    .bg(gpui::transparent_black())
    .shadow(Vec::new())
    .font_weight(FontWeight::NORMAL)
}

#[allow(clippy::too_many_arguments)]
fn control(
    id: String,
    text: &str,
    target: Target,
    team: &Team,
    revision: Option<u64>,
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Option<Div> {
    let note = revision.and_then(|revision| state.team_controls.label(team, revision, &target));
    let action = revision
        .filter(|revision| state.team_controls.can_request(team, *revision, &target))
        .map(|revision| {
            let submit = submit.clone();
            let intent = Intent::TeamControl {
                revision,
                master_id: team.session_id.clone(),
                target,
            };
            button(id, text, text.to_owned(), None, palette, move |_| {
                submit(intent.clone())
            })
        });
    (note.is_some() || action.is_some()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(action)
            .children(note.map(|note| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(safe_text(&note))
            }))
    })
}

fn open_child(
    id: &str,
    text: &str,
    child: &ui::TeamChild,
    team: &Team,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let session_id = child.session_id.clone();
    let button_id = if id == "team-open-selected" {
        id.into()
    } else {
        format!("{id}-{session_id}")
    };
    let label = format!("{text}: {}", safe_text(&child.title));
    if let Some(revision) = revision {
        let submit = submit.clone();
        let intent = team::open_child(team, revision, child);
        button(button_id, text, label, None, palette, move |_| {
            submit(intent.clone())
        })
    } else {
        super::disabled_button(button_id, text, label)
            .h(px(32.))
            .text_color(rgb(palette.secondary_ink))
    }
}

fn button(
    id: String,
    text: &str,
    label: String,
    pressed: Option<bool>,
    palette: ShellPalette,
    activate: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    super::action_button_with_context(
        id.clone(),
        text.to_owned(),
        label,
        pressed,
        Rc::new(activate),
    )
    .debug_selector(|| id)
    .flex()
    .items_center()
    .justify_center()
    .h(px(32.))
    .px_2()
    .py_0()
    .rounded(px(6.))
    .text_size(px(13.))
    .font_weight(FontWeight::SEMIBOLD)
    .text_color(rgb(palette.current_ink))
    .hover(move |style| crate::gpui_host::shell::raise(style, palette))
}
