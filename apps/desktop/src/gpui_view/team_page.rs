mod output;
mod rows;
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

#[derive(Default)]
struct Selection {
    view: team::TeamView,
    ops: team::OpsState,
    blockers: bool,
    scope: Option<(u64, String)>,
    applied_team_jump: Option<u64>,
    output: output::Output,
    agent_runs: BTreeMap<String, (Option<u64>, bool)>,
    message_drafts: BTreeMap<String, String>,
    message_delivery: BTreeMap<String, &'static str>,
    followed_restart: u64,
    message_error: Option<String>,
    return_focus: Option<FocusHandle>,
    navigation: Rc<std::cell::RefCell<rows::Navigation>>,
}

const FOLDER_PREFIX: &str = "dir:";

#[derive(Default)]
struct Folders {
    lead: Option<String>,
    children: Vec<(String, String)>,
    shells: Vec<(String, String)>,
}

impl Folders {
    fn of(state: &crate::ui::State, team: &Team) -> Self {
        let Some(lead) = state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.clone())
        else {
            return Self::default();
        };
        let rows = state
            .connection
            .revision()
            .and_then(|revision| crate::view::visible(&state.sessions, Some(revision)));
        let children: Vec<(String, String)> = team
            .children
            .iter()
            .map(|child| {
                let directory = rows
                    .and_then(|page| page.items.iter().find(|row| row.id == child.session_id))
                    .and_then(|row| row.directory.clone())
                    .unwrap_or_else(|| lead.clone());
                (child.session_id.clone(), directory)
            })
            .collect();
        let shells = team
            .shells
            .iter()
            .map(|shell| {
                let root = children
                    .iter()
                    .map(|(_, directory)| directory)
                    .chain(std::iter::once(&lead))
                    .filter(|root| std::path::Path::new(&shell.directory).starts_with(root))
                    .max_by_key(|root| root.len())
                    .unwrap_or(&shell.directory);
                (shell.id.clone(), root.clone())
            })
            .collect();
        Self {
            lead: Some(lead),
            children,
            shells,
        }
    }

    fn scope(&self, path: &str) -> team::FolderScope {
        let ids = |items: &[(String, String)]| {
            items
                .iter()
                .filter(|(_, directory)| directory == path)
                .map(|(id, _)| id.clone())
                .collect()
        };
        team::FolderScope {
            children: ids(&self.children),
            shells: ids(&self.shells),
        }
    }

    fn choices(&self) -> Vec<(String, String)> {
        let paths: BTreeSet<&str> = self
            .children
            .iter()
            .chain(&self.shells)
            .map(|(_, directory)| directory.as_str())
            .collect();
        let name = |path: &str| {
            std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path)
                .to_owned()
        };
        paths
            .iter()
            .map(|path| {
                let short = name(path);
                let shared = paths.iter().filter(|other| name(other) == short).count() > 1;
                (
                    format!("{FOLDER_PREFIX}{path}"),
                    safe_text(if shared { path } else { &short }),
                )
            })
            .collect()
    }
}

fn project_choices(
    projects: &[(String, String, BTreeSet<String>)],
    folders: &Folders,
) -> Vec<(String, String)> {
    projects
        .iter()
        .filter(|(_, name, _)| !name.trim().is_empty())
        .map(|(id, name, _)| (id.clone(), name.clone()))
        .chain(folders.choices())
        .collect()
}

impl Selection {
    fn observe_agents(&mut self, team: &Team) {
        let runs: BTreeMap<_, _> = team
            .children
            .iter()
            .map(|child| {
                (
                    child.session_id.clone(),
                    (child.created, team::is_child_active(&child.status)),
                )
            })
            .collect();
        for (id, (created, active)) in &self.agent_runs {
            if runs
                .get(id)
                .is_some_and(|(start, running)| start == created && (*active || !*running))
            {
                continue;
            }
            self.message_drafts.remove(id);
            self.message_delivery.remove(id);
            if matches!(&self.ops.detail, Some((team::OpsDetail::Agent, Some(selected))) if selected == id)
            {
                self.ops.detail = None;
            }
        }
        self.agent_runs = runs;
    }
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
        "failed" | "lost" | "timeout" | "memory-limit" => Status::Failed,
        "completed" | "exited" => Status::Done,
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
        let master_id = self
            .state
            .chat
            .selected_session
            .as_ref()
            .or_else(|| self.state.chat.session.as_ref().map(|session| &session.id));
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
        let actionable_revision = team::current(&self.state).map(|(_, revision)| revision);
        let selection = display_source.map(|id| {
            window.use_keyed_state(SharedString::from(format!("team-{id}")), cx, |_, _| {
                Selection::default()
            })
        });
        if let (Some(data), Some(selection)) = (data, &selection) {
            selection.update(cx, |state, _| {
                let scope = (self.state.connection.generation, data.session_id.clone());
                if state.scope.as_ref() != Some(&scope) {
                    *state = Selection {
                        scope: Some(scope),
                        ..Default::default()
                    };
                }
                if let Some(jump) = &self.state.project_home.team_jump
                    && jump.generation == self.state.connection.generation
                    && jump.root_session_id == data.session_id
                    && state.applied_team_jump != Some(jump.nonce)
                {
                    state.applied_team_jump = Some(jump.nonce);
                    state.ops.view = team::OpsView::Tree;
                    state.ops.detail = None;
                    state.ops.filters.project_id = Some(jump.group_id.clone());
                    state.ops.filters.state = team::StateFilter::All;
                    state.ops.filters.machine_id = None;
                }
                if let Some(screen_id) = self.jump {
                    let chosen = state
                        .view
                        .selected(data)
                        .map(|child| child.session_id.clone());
                    state.ops.apply_jump(screen_id, data, chosen.as_deref());
                    if matches!(screen_id, 9 | 11) {
                        state.view.layout = team::Layout::List;
                    }
                    if state.ops.view == team::OpsView::Running {
                        state.ops.filters.state = team::StateFilter::All;
                    }
                }
            });
        }
        let view = selection
            .as_ref()
            .map(|selection| selection.read(cx).ops.view)
            .unwrap_or_else(|| {
                self.jump
                    .and_then(team::ops_jump_for_screen)
                    .map(|jump| jump.view)
                    .unwrap_or_default()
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
            .child(
                desk::page_title(
                    "Session family",
                    if view == team::OpsView::Tree {
                        "Team"
                    } else {
                        view.label()
                    },
                    palette,
                )
                .flex_none(),
            );
        let back = self.submit.clone();
        let back = desk::pill(
            "team-back-focus".into(),
            "\u{2190} Focus",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move || back(Intent::Show(ui::Page::Chat))),
        );
        let more = window.use_keyed_state("team-options-open", cx, |_, _| false);
        let more_open = *more.read(cx);
        let more_toggle = desk::pill_with_context(
            "team-options".into(),
            "\u{2318} More",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                more.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                });
            }),
        )
        .aria_expanded(more_open);
        let summary = div()
            .text_size(px(crate::presentation::tokens::LABEL.size))
            .line_height(px(16.))
            .text_color(rgb(palette.secondary_ink))
            .child(
                if selection
                    .as_ref()
                    .is_some_and(|selected| selected.read(cx).ops.filters.is_active())
                {
                    "Filtered results".to_string()
                } else {
                    team::summary(data)
                },
            );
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
                                    state.ops.detail = None;
                                    cx.notify();
                                });
                            });
                            let key = match layout {
                                team::Layout::List => "list",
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
                    .children(more_open.then_some(summary))
                    .children(more_open.then(|| controls.flex_none()))
                    .children(selection.is_some().then_some(more_toggle))
                    .child(back.ml_auto()),
            ),
        );
        let (Some(_), Some(selection), Some(data)) = (display_source, selection, data) else {
            let (label, role) = match (&self.state.team, display_source) {
                (_, None) => (
                    match view {
                        team::OpsView::Subagents => "Open a Session to see its subagents.".into(),
                        team::OpsView::Shells => "Open a Session to see its shells.".into(),
                        _ => "Open a Session to see its Team.".into(),
                    },
                    Role::Status,
                ),
                (Read::Loading, _) => ("Reading direct subagents…".into(), Role::Status),
                (Read::Failed(error), _) => (safe_text(error), Role::Alert),
                _ => ("Team activity unavailable.".into(), Role::Status),
            };
            return root.child(
                div()
                    .id("team-read-status")
                    .debug_selector(|| "team-read-status".into())
                    .role(role)
                    .aria_label(label.clone())
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(label),
            );
        };

        let receipts: Vec<_> = actionable_revision
            .into_iter()
            .flat_map(|revision| {
                self.state
                    .team_shell_controls
                    .scoped(revision, &data.session_id)
            })
            .collect();
        let archives: Vec<_> = actionable_revision
            .into_iter()
            .flat_map(|revision| self.state.team_archives.scoped(revision, data))
            .collect();
        let mut data = data.clone();
        data.children.retain(|child| {
            !archives
                .iter()
                .any(|r| r.removed() && r.child_id == child.session_id)
        });
        data.shells.retain(|shell| {
            !receipts.iter().any(|result| {
                result.removed
                    && !team::is_shell_running(&shell.status)
                    && result.request.shell_id == shell.id
                    && result.request.owner_id == shell.owner_session_id
            })
        });
        let data = Arc::new(data);
        let mut ops_snapshot = selection.read(cx).ops.clone();
        let device = rows::device(&self.state);
        let machine_id = device.as_ref().map(|(id, _)| *id);
        let selected_machine = ops_snapshot.filters.machine_id.as_deref();
        let outside_machine = selected_machine.is_some() && selected_machine != machine_id;
        let machine_name = match (&device, selected_machine) {
            (_, None) => "All machines",
            (Some((id, name)), Some(selected)) if selected == *id => name,
            _ => "Machine unavailable",
        };
        let project_menu_open = window.use_keyed_state("team-project-menu-open", cx, |_, _| false);
        let projects_open = *project_menu_open.read(cx);
        let state_menu_open = window.use_keyed_state("team-state-menu-open", cx, |_, _| false);
        let states_open = *state_menu_open.read(cx);
        let projects: Vec<(String, String, BTreeSet<String>)> =
            crate::view::visible(&self.state.projects, actionable_revision)
                .map(|groups| {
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
        let empty_project = BTreeSet::new();
        let folders = Folders::of(&self.state, &data);
        let selected_folder = ops_snapshot
            .filters
            .project_id
            .as_deref()
            .and_then(|id| id.strip_prefix(FOLDER_PREFIX))
            .map(str::to_owned);
        ops_snapshot.filters.folder = selected_folder.as_deref().map(|path| folders.scope(path));
        let folder = ops_snapshot.filters.folder.clone();
        let group_id = ops_snapshot
            .filters
            .project_id
            .as_deref()
            .filter(|_| selected_folder.is_none());
        let project_sessions = group_id.map(|pid| {
            projects
                .iter()
                .find(|(id, _, _)| id == pid)
                .map(|(_, _, members)| members)
                .unwrap_or(&empty_project)
        });
        let in_project = |owner: &str| {
            !outside_machine
                && project_sessions.is_none_or(|members| {
                    members.contains(owner) || members.contains(&data.session_id)
                })
                && folder.as_ref().is_none_or(|folder| {
                    folder.children.contains(owner)
                        || (owner == data.session_id && selected_folder == folders.lead)
                })
        };
        let visible_children =
            team::filter_children(&data, &ops_snapshot, project_sessions, machine_id);
        let visible_shells =
            team::filter_shells(&data, &ops_snapshot, project_sessions, machine_id);

        selection.update(cx, |state, cx| {
            if self.jump.is_some() {
                match &mut state.ops.detail {
                    Some((team::OpsDetail::Shell, selected)) => {
                        *selected = visible_shells.first().map(|shell| shell.id.clone());
                    }
                    Some((team::OpsDetail::Agent, selected))
                        if !visible_children
                            .iter()
                            .any(|child| Some(&child.session_id) == selected.as_ref()) =>
                    {
                        *selected = visible_children
                            .first()
                            .map(|child| child.session_id.clone());
                    }
                    Some((team::OpsDetail::Agent, _)) | None => {}
                }
            }
            state.observe_agents(&data);
            let mut awaiting_replacement = false;
            for receipt in &receipts {
                let request = &receipt.request;
                let inspecting = matches!(&state.ops.detail,
                    Some((team::OpsDetail::Shell, Some(id))) if id == &request.shell_id
                );
                if inspecting && receipt.removed {
                    state.ops.detail = None;
                }
                if let Some(replacement) = &receipt.replacement
                    && request.ticket > state.followed_restart
                {
                    if inspecting {
                        if !data.shells.iter().any(|shell| {
                            &shell.id == replacement && shell.owner_session_id == request.owner_id
                        }) {
                            awaiting_replacement = true;
                            continue;
                        }
                        state.ops.detail =
                            Some((team::OpsDetail::Shell, Some(replacement.clone())));
                    }
                    state.followed_restart = request.ticket;
                }
            }
            if outside_machine {
                state.ops.detail = None;
            }
            if let Some((kind, Some(id))) = &state.ops.detail {
                let outside_project = match kind {
                    team::OpsDetail::Agent => !in_project(id),
                    team::OpsDetail::Shell => data
                        .shells
                        .iter()
                        .find(|shell| &shell.id == id)
                        .is_some_and(|shell| match &folder {
                            Some(folder) => !folder.shells.contains(&shell.id),
                            None => !in_project(&shell.owner_session_id),
                        }),
                };
                if outside_project {
                    state.ops.detail = None;
                }
            }
            let shell = match &state.ops.detail {
                Some((team::OpsDetail::Shell, Some(id))) => {
                    data.shells.iter().find(|shell| &shell.id == id)
                }
                Some((team::OpsDetail::Agent, Some(id))) => {
                    state.view.select(&data, id);
                    None
                }
                _ => None,
            };
            let missing = shell.is_none()
                && !awaiting_replacement
                && matches!(state.ops.detail, Some((team::OpsDetail::Shell, Some(_))));
            if !state
                .output
                .sync(shell, &self.state, actionable_revision, &self.submit, cx)
                || missing
            {
                state.ops.detail = Some((team::OpsDetail::Shell, None));
            }
        });

        ops_snapshot.detail = selection.read(cx).ops.detail.clone();
        let (running_children, running_shells) =
            team::running_for_scope(&data, &ops_snapshot, project_sessions, machine_id);
        let running_total = running_children.len() + running_shells.len();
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
                    let partial = data.shells_partial && view != team::OpsView::Subagents;
                    let label = format!("{} · {}", view.label(), team::count_label(count, partial));
                    let select = selection.clone();
                    let activate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                        select.update(cx, |state, cx| {
                            state.ops.view = view;
                            if view == team::OpsView::Running {
                                state.ops.filters.state = team::StateFilter::All;
                            }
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
            desk::pill_with_context(
                "team-machine-filter-toggle".into(),
                &format!("{machine_name} \u{25be}"),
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
            .debug_selector(|| "team-filters-clear".into())
        });

        let state_toggle = (ops_snapshot.view != team::OpsView::Running).then(|| {
            let open = state_menu_open.clone();
            desk::pill_with_context(
                "team-filter-state-toggle".into(),
                &format!("{} \u{25be}", ops_snapshot.filters.state.label()),
                if states_open {
                    Tone::Primary
                } else {
                    Tone::Quiet
                },
                30.,
                palette,
                Rc::new(move |cx| {
                    open.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                }),
            )
            .aria_expanded(states_open)
        });

        let state_menu = (states_open && ops_snapshot.view != team::OpsView::Running).then(|| {
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome))
                .id("team-state-filter")
                .role(Role::Group)
                .aria_label("State filter")
                .children(team::StateFilter::ALL.into_iter().map(|filter| {
                    let select = selection.clone();
                    let close = state_menu_open.clone();
                    let active = ops_snapshot.filters.state == filter;
                    desk::pill_with_context(
                        format!("team-filter-state-{}", filter.key()),
                        filter.label(),
                        if active { Tone::Primary } else { Tone::Quiet },
                        28.,
                        palette,
                        Rc::new(move |cx| {
                            close.update(cx, |open, _| *open = false);
                            select.update(cx, |state, cx| {
                                state.ops.detail = None;
                                state.ops.filters.state = filter;
                                cx.notify();
                            });
                        }),
                    )
                }))
        });

        let choices = project_choices(&projects, &folders);
        let empty_notice = ops_snapshot.filters.is_active().then(|| {
            let count = |ops: &team::OpsState, members: Option<&BTreeSet<String>>| {
                let (children, shells) = match ops.view {
                    team::OpsView::Running => team::running_for_scope(&data, ops, members, machine_id),
                    _ => (
                        team::filter_children(&data, ops, members, machine_id),
                        team::filter_shells(&data, ops, members, machine_id),
                    ),
                };
                match ops.view {
                    team::OpsView::Subagents => children.len(),
                    team::OpsView::Shells => shells.len(),
                    team::OpsView::Tree | team::OpsView::Running => children.len() + shells.len(),
                }
            };
            let mut unfiltered = ops_snapshot.clone();
            unfiltered.filters.clear();
            if !outside_machine && (count(&ops_snapshot, project_sessions) > 0 || count(&unfiltered, None) == 0) {
                return None;
            }
            let mut without_project = ops_snapshot.clone();
            without_project.filters.project_id = None;
            without_project.filters.folder = None;
            let mut without_state = ops_snapshot.clone();
            without_state.filters.state = team::StateFilter::All;
            let (selector, message) = if outside_machine {
                ("team-empty-machine", "The selected machine is unavailable. Clear the filter or reconnect to that machine.")
            } else if count(&without_project, None) > 0 {
                ("team-empty-project", "Nothing matches the Project filter.")
            } else if count(&without_state, project_sessions) > 0 {
                ("team-empty-state", "Nothing matches the State filter.")
            } else {
                (
                    "team-empty-filters",
                    "Nothing matches these filters together.",
                )
            };
            let select = selection.clone();
            Some(
                div()
                    .id("team-empty-filtered")
                    .debug_selector(move || selector.into())
                    .role(Role::Status)
                    .aria_label(message)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(line(message, false, palette))
                    .child(
                        desk::pill_with_context(
                            "team-empty-clear".into(),
                            "Clear",
                            Tone::Quiet,
                            28.,
                            palette,
                            Rc::new(move |cx| {
                                select.update(cx, |state, cx| {
                                    state.ops.filters.clear();
                                    cx.notify();
                                });
                            }),
                        )
                        .debug_selector(|| "team-empty-clear".into()),
                    ),
            )
        });
        let empty_notice = empty_notice.flatten();

        let project_toggle = (!choices.is_empty()).then(|| {
            let current = choices
                .iter()
                .find(|(id, _)| ops_snapshot.filters.project_id.as_deref() == Some(id.as_str()))
                .map_or("All projects", |(_, name)| name.as_str());
            let open = project_menu_open.clone();
            desk::pill_with_context(
                "team-filter-project-toggle".into(),
                &format!("{current} \u{25be}"),
                if projects_open {
                    Tone::Primary
                } else {
                    Tone::Quiet
                },
                30.,
                palette,
                Rc::new(move |cx| {
                    open.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                }),
            )
            .aria_expanded(projects_open)
        });

        let project_menu = projects_open.then(|| {
            let all_select = selection.clone();
            let all_close = project_menu_open.clone();
            let all_active = ops_snapshot.filters.project_id.is_none();
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome))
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
                        all_close.update(cx, |open, _| *open = false);
                        all_select.update(cx, |state, cx| {
                            state.ops.detail = None;
                            state.ops.machine_menu_open = false;
                            state.ops.filters.project_id = None;
                            cx.notify();
                        });
                    }),
                ))
                .children(choices.iter().map(|(id, name)| {
                    let select = selection.clone();
                    let close = project_menu_open.clone();
                    let pid = id.clone();
                    let active = ops_snapshot.filters.project_id.as_deref() == Some(id.as_str());
                    desk::pill_with_context(
                        format!("team-filter-project-{id}"),
                        name,
                        if active { Tone::Primary } else { Tone::Quiet },
                        28.,
                        palette,
                        Rc::new(move |cx| {
                            close.update(cx, |open, _| *open = false);
                            select.update(cx, |state, cx| {
                                state.ops.detail = None;
                                state.ops.machine_menu_open = false;
                                state.ops.filters.project_id = Some(pid.clone());
                                cx.notify();
                            });
                        }),
                    )
                }))
        });

        let machine_menu = ops_snapshot.machine_menu_open.then(|| {
            let option = |key: &str, name: &str, id: Option<&str>| {
                let select = selection.clone();
                let active = selected_machine == id;
                let id = id.map(str::to_owned);
                desk::pill_with_context(
                    key.into(),
                    name,
                    if active { Tone::Primary } else { Tone::Quiet },
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        select.update(cx, |state, cx| {
                            state.ops.filters.machine_id.clone_from(&id);
                            state.ops.machine_menu_open = false;
                            cx.notify();
                        });
                    }),
                )
                .aria_toggled(if active {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .max_w_full()
                .truncate()
            };
            let menu = div()
                .scene_probe("team-machine-menu")
                .id("team-machine-menu")
                .debug_selector(|| "team-machine-single-source".into())
                .role(Role::Group)
                .aria_label("Machine filter")
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.chrome));
            let menu = if let Some((id, name)) = &device {
                menu.child(option("team-machine-option-all", "All machines", None))
                    .child(option("team-machine-option-active", name, Some(id)))
            } else {
                menu.child(option("team-machine-all", "All machines", None))
                    .child(line(&rows::machine(&self.state), false, palette))
                    .child(line("No registered machine reported.", false, palette))
            };
            let available = actionable_revision
                .filter(|_| !self.state.system_busy && self.state.remote_pending.is_none());
            menu.when_some(available, |menu, revision| {
                let send = self.submit.clone();
                let source = ui::ModelSource::Session(data.session_id.clone());
                menu.child(desk::pill(
                    "team-machine-refresh".into(),
                    "Refresh machine",
                    Tone::Quiet,
                    28.,
                    palette,
                    Rc::new(move || {
                        send(Intent::RefreshRemote {
                            revision,
                            source: source.clone(),
                            discard_pairing: false,
                        })
                    }),
                ))
            })
        });

        let undo_bar = actionable_revision.and_then(|revision| {
            let master_id = data.session_id.clone();
            let send = self.submit.clone();
            let (label, intent) = if let Some(receipt) = receipts
                .iter()
                .filter(|r| in_project(&r.request.owner_id) && r.permits(ShellAction::Restore))
                .max_by_key(|r| r.request.ticket)
            {
                let shell_id = receipt.request.shell_id.clone();
                (
                    format!("Removed shell {}", safe_text(&shell_id)),
                    Intent::TeamShellControl {
                        revision,
                        master_id,
                        shell_id,
                        action: ShellAction::Restore,
                        expected_pid: None,
                    },
                )
            } else {
                let receipt = archives
                    .iter()
                    .filter(|r| {
                        in_project(&r.child_id)
                            && r.removed()
                            && matches!(
                                r.phase,
                                crate::team_control::Phase::Confirmed
                                    | crate::team_control::Phase::Failed(_)
                            )
                    })
                    .max_by_key(|r| r.ticket)?;
                (
                    format!("Removed subagent {}", safe_text(&receipt.title)),
                    receipt.restore(),
                )
            };
            Some(
                div()
                    .id("team-ops-undo")
                    .role(Role::Status)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(line(&label, false, palette))
                    .child(desk::pill(
                        "team-ops-undo-button".into(),
                        "Undo",
                        Tone::Quiet,
                        tokens::CONTROL_DENSE,
                        palette,
                        Rc::new(move || send(intent.clone())),
                    )),
            )
        });

        let state_filter = state_toggle.map(|toggle| filter_dropdown(toggle, state_menu));
        let (tree_state_filter, state_filter) = if ops_snapshot.view == team::OpsView::Tree {
            (state_filter, None)
        } else {
            (None, state_filter)
        };
        root = root
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(project_toggle.map(|toggle| filter_dropdown(toggle, project_menu)))
                    .child(filter_dropdown(machine_toggle, machine_menu))
                    .children(state_filter)
                    .children(clear_filters),
            )
            .children(more_open.then(|| {
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(nav_bar)
                    .children(tree_state_filter)
            }))
            .children(empty_notice)
            .children(undo_bar)
            .children(
                archives
                    .iter()
                    .filter(|entry| in_project(&entry.child_id))
                    .filter_map(|entry| {
                        let message = match &entry.phase {
                            crate::team_control::Phase::Failed(error)
                            | crate::team_control::Phase::NotConfirmed(error) => error.as_str(),
                            crate::team_control::Phase::Requested if entry.archived => "Removing…",
                            crate::team_control::Phase::Requested => "Restoring…",
                            crate::team_control::Phase::Confirmed => return None,
                        };
                        Some(line(
                            &format!("{} · {}", safe_text(&entry.title), safe_text(message)),
                            false,
                            palette,
                        ))
                    }),
            )
            .children(
                receipts
                    .iter()
                    .filter(|r| in_project(&r.request.owner_id))
                    .filter_map(|r| match &r.phase {
                        crate::team_control::Phase::Failed(error)
                        | crate::team_control::Phase::NotConfirmed(error) => Some(line(
                            &format!(
                                "{} · {}: {error}",
                                r.request.shell_id,
                                r.request.action.wire()
                            ),
                            false,
                            palette,
                        )),
                        _ => None,
                    }),
            );

        if outside_machine {
            if let Some(previous) = selection.update(cx, |state, _| state.return_focus.take()) {
                window.focus(&previous, cx);
            }
            return root;
        }
        let now = crate::gpui_host::shell::now_ms();
        let master_title = self
            .state
            .chat
            .session
            .as_ref()
            .map(|session| safe_text(&session.title));

        let details = if let Some((detail_kind, detail_id)) = ops_snapshot.detail.clone() {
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
            let output_snapshot = selection.read(cx).output.pane(&selection, palette);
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
                    output_snapshot,
                    &selection,
                    &self.submit,
                    palette,
                )
                .into_any_element(),
            };
            let focus = window.use_keyed_state(
                format!("team-focus-{detail_kind:?}-{detail_id:?}"),
                cx,
                |window, cx| {
                    let handle = cx.focus_handle();
                    let previous = window.focused(cx);
                    selection.update(cx, |state, _| {
                        if state.return_focus.is_none() {
                            state.return_focus = previous;
                        }
                    });
                    window.focus(&handle, cx);
                    handle
                },
            );
            Some(
                div()
                    .id("team-detail-scroll")
                    .track_focus(focus.read(cx))
                    .debug_selector(|| "team-detail-scroll".into())
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scroll()
                    .when(wide, |panel| panel.flex_none().w(px(358.)))
                    .when(!wide, |panel| panel.flex_1())
                    .child(detail_view)
                    .when_some(
                        selection.read(cx).message_error.as_deref(),
                        |panel, error| panel.child(line(error, false, palette)),
                    ),
            )
        } else {
            if let Some(previous) = selection.update(cx, |state, _| state.return_focus.take()) {
                window.focus(&previous, cx);
            }
            None
        };
        if details.is_some() || ops_snapshot.machine_menu_open {
            let close = selection.clone();
            root = root.on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" {
                    close.update(cx, |state, cx| {
                        if state.ops.machine_menu_open {
                            state.ops.machine_menu_open = false;
                        } else {
                            state.ops.detail = None;
                        }
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            });
        }
        if details.is_some()
            || ops_snapshot.view != team::OpsView::Subagents
            || selection.read(cx).view.layout == team::Layout::List
        {
            let mut body = div().flex().flex_1().min_w_0().min_h_0().gap_4();
            if wide || details.is_none() {
                let navigation = selection.read(cx).navigation.clone();
                navigation.borrow_mut().begin();
                let scroll = window
                    .use_keyed_state(
                        format!(
                            "team-scroll-{}-{}",
                            data.session_id,
                            ops_snapshot.view.key()
                        ),
                        cx,
                        |_, _| ScrollHandle::new(),
                    )
                    .read(cx)
                    .clone();
                let rows = rows::Rows {
                    navigation: navigation.clone(),
                    cx,
                    data: &data,
                    page: &self,
                    revision: actionable_revision,
                    ops: &ops_snapshot,
                    selection: &selection,
                    now,
                };
                let tree =
                    team::build_team_tree(&data, &ops_snapshot, project_sessions, machine_id);
                let list = if ops_snapshot.view == team::OpsView::Running {
                    rows.render(&tree, &running_children, &running_shells)
                } else {
                    rows.render(&tree, &visible_children, &visible_shells)
                };
                navigation.borrow_mut().finish();
                body = body.child(
                    div()
                        .id(SharedString::from(format!(
                            "team-{}-scroll",
                            ops_snapshot.view.key()
                        )))
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .on_key_down(move |event, window, cx| {
                            navigation.borrow().navigate(event, window, cx, &scroll)
                        })
                        .child(list),
                );
            }
            return root.child(body.children(details));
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
            .filter(|child| visible_children.contains(child))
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
                    Target::Subagent(child.session_id.clone(), child.run),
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

fn shell_records_for(state: &ui::State) -> &[team::ShellRecord] {
    crate::view::displayable_at(&state.team_shell_records, &state.connection)
        .map(|(records, _)| records.as_slice())
        .unwrap_or(&[])
}

fn shell_action_buttons(
    shell: &ui::TeamShell,
    data: &Team,
    revision: Option<u64>,
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Vec<AnyElement> {
    let Some(revision) = revision else {
        return Vec::new();
    };
    let result = state
        .team_shell_controls
        .result(revision, &data.session_id, &shell.id);
    let mut buttons = Vec::new();
    if let Some(result) = result {
        if result.phase == crate::team_control::Phase::Requested {
            buttons.push(
                line(
                    &format!(
                        "{} requested…",
                        team::state_label(result.request.action.wire())
                    ),
                    false,
                    palette,
                )
                .into_any_element(),
            );
        }
        if let Some(id) = &result.replacement {
            buttons.push(line(&format!("Restarted as {id}"), true, palette).into_any_element());
        }
    }
    for (action, label, tone) in [
        (ShellAction::Stop, "Stop", Tone::Danger),
        (ShellAction::Restart, "Restart", Tone::Primary),
        (ShellAction::Remove, "Remove", Tone::Quiet),
    ] {
        if !crate::team_control::shell_action_allowed(&shell.status, action, shell.pid, shell.pid)
            || result.is_some_and(|r| !r.permits(action))
        {
            continue;
        }
        let send = submit.clone();
        let intent = Intent::TeamShellControl {
            revision,
            master_id: data.session_id.clone(),
            shell_id: shell.id.clone(),
            action,
            expected_pid: shell.pid,
        };
        buttons.push(
            desk::pill(
                format!("team-shell-detail-{}-{}", action.wire(), shell.id),
                label,
                tone,
                tokens::CONTROL_SMALL,
                palette,
                Rc::new(move || send(intent.clone())),
            )
            .into_any_element(),
        );
    }
    buttons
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
        "Close detail",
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
    let stop_subtree = revision.and_then(|revision| {
        let mut intents: Vec<_> = linked_shells
            .iter()
            .filter_map(|shell| rows::stop_shell(state, data, shell, revision))
            .collect();
        if intents.is_empty() {
            return None;
        }
        let target = Target::Subagent(child.session_id.clone(), child.run);
        if state.team_controls.can_request(data, revision, &target) {
            intents.push(Intent::TeamControl {
                revision,
                master_id: data.session_id.clone(),
                target,
            });
        }
        let send = submit.clone();
        Some(desk::pill(
            format!("team-stop-subtree-{}", child.session_id),
            "Stop subtree",
            Tone::Danger,
            tokens::CONTROL_SMALL,
            palette,
            Rc::new(move || {
                for intent in &intents {
                    send(intent.clone());
                }
            }),
        ))
    });
    let settled = matches!(
        child.status.as_str(),
        "completed" | "cancelled" | "failed" | "lost"
    );
    let revision = revision.filter(|rev| {
        !state.team_archives.scoped(*rev, data).any(|entry| {
            entry.child_id == child.session_id
                && matches!(
                    entry.phase,
                    crate::team_control::Phase::Requested
                        | crate::team_control::Phase::NotConfirmed(_)
                )
        })
    });
    let created = child.created;
    let resume_agent = revision
        .filter(|_| settled)
        .zip(child.run)
        .map(|(rev, run)| {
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
                        run,
                        created,
                        revision: rev,
                        master_id: master.clone(),
                        child_id: cid.clone(),
                    });
                }),
            )
        });
    let remove_agent = revision
        .filter(|_| {
            settled
                && linked_shells
                    .iter()
                    .all(|shell| !team::is_shell_running(&shell.status))
        })
        .map(|rev| {
            let send = submit.clone();
            let intent = Intent::ArchiveTeamChild {
                revision: rev,
                master_id: data.session_id.clone(),
                child_id: child.session_id.clone(),
                created: child.created,
                archived: true,
            };
            desk::pill(
                format!("team-remove-agent-{}", child.session_id),
                "Remove from list",
                Tone::Quiet,
                30.,
                palette,
                Rc::new(move || send(intent.clone())),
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
    card = card.children(rows::project_link(
        state,
        data,
        &child.session_id,
        revision,
        submit,
        palette,
    ));
    if let Some(revision) = revision {
        let session_id = data.session_id.clone();
        let open = submit.clone();
        card = card.child(desk::pill(
            format!("team-detail-lead-{}", child.session_id),
            "Open team lead Session",
            Tone::Quiet,
            tokens::CONTROL_DENSE,
            palette,
            Rc::new(move || {
                open(Intent::SelectSession {
                    revision,
                    session_id: session_id.clone(),
                })
            }),
        ));
    }
    card = card.child(fact("Machine", &rows::machine(state), palette));
    if let Some(directory) = crate::view::displayable(&state.sessions, &state.connection)
        .and_then(|page| page.items.iter().find(|row| row.id == child.session_id))
        .and_then(|row| row.directory.as_deref())
    {
        card = card.child(fact("Directory", directory, palette));
    }
    card = card.child(fact(
        "Branch",
        &super::branch_text(state, &child.session_id, revision, submit),
        palette,
    ));
    for (label, value) in team::detail(master_title, child, now) {
        card = card.child(fact(label, &value, palette));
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
            Target::Subagent(child.session_id.clone(), child.run),
            data,
            revision,
            state,
            submit,
            palette,
        ));
    if let Some(rev) = revision
        && let Some(run) = child.run
        && matches!(
            child.status.as_str(),
            "running" | "starting" | "waiting" | "supervising"
        )
        && let Some(focus) = message_focus
    {
        let cid_key = child.session_id.clone();
        let child_id = child.session_id.clone();
        let master_id = data.session_id.clone();
        let sel_key = selection.clone();
        let sel_send = selection.clone();
        let submit = submit.clone();
        let deliver: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let intent = sel_send.update(cx, |state, cx| {
                let text = state.message_drafts.get(&child_id)?.trim().to_owned();
                if text.is_empty() {
                    return None;
                }
                let message_id = match crate::application::new_id("msg_") {
                    Ok(id) => id,
                    Err(error) => {
                        state.message_error = Some(error.to_string());
                        cx.notify();
                        return None;
                    }
                };
                let delivery = state
                    .message_delivery
                    .get(&child_id)
                    .copied()
                    .unwrap_or("steer")
                    .to_owned();
                state.message_error = None;
                state.message_drafts.remove(&child_id);
                cx.notify();
                Some(Intent::SubagentMessage {
                    run,
                    created,
                    revision: rev,
                    master_id: master_id.clone(),
                    child_id: child_id.clone(),
                    message_id,
                    text,
                    delivery,
                })
            });
            if let Some(intent) = intent {
                submit(intent);
            }
        });
        let enter = deliver.clone();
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
                            .debug_selector(|| {
                                format!("team-agent-message-input-{}", child.session_id)
                            })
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
                                    enter(cx);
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
                        deliver,
                    )),
            );
    }
    if !linked_shells.is_empty() {
        card = card.child(desk::stat_label("Linked shells", palette));
        for shell in linked_shells {
            let sel = selection.clone();
            let id = shell.id.clone();
            let label = rows::record(state, shell).map_or("Shell output", |r| r.command.as_str());
            card = card.child(desk::pill_with_context(
                format!("team-linked-shell-{id}"),
                &safe_text(label),
                Tone::Quiet,
                tokens::CONTROL_SMALL,
                palette,
                Rc::new(move |cx| {
                    sel.update(cx, |s, cx| {
                        s.ops.detail = Some((team::OpsDetail::Shell, Some(id.clone())));
                        cx.notify();
                    })
                }),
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
    output_pane: Div,
    selection: &Entity<Selection>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let back_sel = selection.clone();
    let back = desk::pill_with_context(
        "team-shell-back".into(),
        "Close detail",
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
                    s.ops.detail = Some((team::OpsDetail::Agent, Some(owner_id.clone())));
                    cx.notify();
                });
            }),
        )
    });
    let owner_btn = owner_btn.or_else(|| {
        let revision = revision?;
        if shell.owner_session_id != data.session_id {
            return None;
        }
        let session_id = data.session_id.clone();
        let open = submit.clone();
        Some(desk::pill(
            format!("team-shell-open-owner-{}", shell.id),
            "Open team lead Session",
            Tone::Quiet,
            tokens::CONTROL_DENSE,
            palette,
            Rc::new(move || {
                open(Intent::SelectSession {
                    revision,
                    session_id: session_id.clone(),
                })
            }),
        ))
    });
    let session_title = data
        .children
        .iter()
        .find(|child| child.session_id == shell.owner_session_id)
        .map(|child| safe_text(&child.title))
        .or_else(|| {
            (shell.owner_session_id == data.session_id)
                .then(|| master_title.map(safe_text))
                .flatten()
        })
        .unwrap_or_else(|| "Runtime sent no value".to_owned());
    let location = match state.connection.mode {
        Some(ui::Mode::Own) => "Local · macOS",
        _ => "On the backend machine",
    };
    let record = rows::record(state, shell);
    let pid_text = shell
        .pid
        .map(|pid| pid.to_string())
        .unwrap_or_else(|| "No PID".to_owned());
    let exit_text = record
        .and_then(|rec| rec.exit)
        .map(|exit| format!("Exit {exit}"));
    let shell_bin = record.and_then(|rec| rec.shell.as_deref()).map(safe_text);
    let command_text = record
        .map(|rec| safe_text(&rec.command))
        .filter(|cmd| !cmd.trim().is_empty())
        .unwrap_or_else(|| safe_text(&shell.id));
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
        .child(line(&command_text, true, palette))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(shell_action_buttons(
                    shell,
                    data,
                    revision.filter(|_| record.is_some()),
                    state,
                    submit,
                    palette,
                )),
        )
        .children(rows::project_link(
            state,
            data,
            &shell.owner_session_id,
            revision,
            submit,
            palette,
        ))
        .when_some(owner_btn, |card, button| card.child(button))
        .when(!owner_is_child, |card| {
            card.child(fact("Owner", &owner, palette))
        })
        .child(
            fact("Session", &session_title, palette).debug_selector(|| "team-shell-session".into()),
        )
        .child(fact("Machine", &rows::machine(state), palette))
        .child(fact("Location", location, palette))
        .child(fact(
            "Directory",
            record
                .and_then(|record| record.cwd.as_deref())
                .unwrap_or(&shell.directory),
            palette,
        ))
        .child(fact(
            "Branch",
            &super::branch_text(state, &shell.owner_session_id, revision, submit),
            palette,
        ))
        .child(
            fact("Command", &command_text, palette).debug_selector(|| "team-shell-command".into()),
        )
        .when_some(shell_bin, |card, bin| {
            card.child(fact("Shell", &bin, palette))
        })
        .child(fact("Process", &pid_text, palette))
        .child(fact("Shell ID", &shell.id, palette))
        .when_some(
            record.and_then(|r| rows::elapsed(r, crate::gpui_host::shell::now_ms())),
            |card, time| card.child(fact("Elapsed", &time, palette)),
        )
        .when_some(exit_text, |card, text| {
            card.child(fact("Status", &text, palette).debug_selector(|| {
                format!(
                    "team-shell-exit-{}-{}",
                    shell.id,
                    text.trim_start_matches("Exit ")
                )
            }))
        })
        .child(output_pane)
}

fn fact(label: &str, value: &str, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_start()
        .justify_between()
        .min_w_0()
        .gap_2()
        .child(desk::stat_label(label, palette))
        .child(
            div()
                .min_w_0()
                .text_size(px(tokens::BODY.size))
                .line_height(px(tokens::BODY.line))
                .text_color(rgb(palette.ink))
                .child(spoken(Role::Label, safe_text(value), safe_text(value))),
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

fn filter_dropdown(toggle: impl IntoElement, menu: Option<gpui::Stateful<gpui::Div>>) -> gpui::Div {
    div().relative().child(toggle).children(menu.map(|menu| {
        div().absolute().top(px(34.)).left_0().child(gpui::deferred(
            gpui::anchored()
                .snap_to_window_with_margin(px(8.))
                .child(menu.w(px(260.)).occlude()),
        ))
    }))
}

#[cfg(test)]
mod tests;
