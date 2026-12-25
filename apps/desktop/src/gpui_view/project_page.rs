mod create;
mod members_v3;
mod overview;
mod settings_v3;
mod v3;

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Div, Entity, FontWeight, Role, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use super::{
    SceneProbe,
    desk::{self, MONO, Status, Tone},
};
use crate::{
    application::{Concurrency, DecisionCategory, DelegatedDecisions},
    presentation::ShellPalette,
    ui::{self, DisplayValue, Intent, ProjectBoardTarget, Read},
};

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) jump: Option<ProjectScreenTarget>,
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProjectScreenTarget {
    Overview,
    NewProject,
    Home,
    Members,
    Settings,
    SwarmBoard,
}

pub(crate) fn project_screen_for_id(id: usize) -> Option<ProjectScreenTarget> {
    match id {
        7 => Some(ProjectScreenTarget::Overview),
        82 => Some(ProjectScreenTarget::NewProject),
        83 => Some(ProjectScreenTarget::Home),
        84 => Some(ProjectScreenTarget::Members),
        85 => Some(ProjectScreenTarget::Settings),
        86 => Some(ProjectScreenTarget::SwarmBoard),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PageCopy {
    eyebrow: &'static str,
    title: &'static str,
    empty_title: &'static str,
    empty_body: &'static str,
}

fn page_copy(target: Option<ProjectScreenTarget>) -> PageCopy {
    match target {
        None | Some(ProjectScreenTarget::Overview) => PageCopy {
            eyebrow: "Coordination · Projects",
            title: "Projects",
            empty_title: "No projects",
            empty_body: "Group a master Session with worker Sessions across repositories to coordinate progress and approvals.",
        },
        Some(ProjectScreenTarget::NewProject) => PageCopy {
            eyebrow: "Project coordination",
            title: "New project",
            empty_title: "No projects",
            empty_body: "Name a project and choose a directory for its master Session.",
        },
        Some(ProjectScreenTarget::Home) => PageCopy {
            eyebrow: "Project coordination",
            title: "Project Home",
            empty_title: "No project yet",
            empty_body: "Create a project to inspect its outcome, next step, priorities, inbox, and recorded decisions.",
        },
        Some(ProjectScreenTarget::Members) => PageCopy {
            eyebrow: "Project coordination",
            title: "Project members",
            empty_title: "No project yet",
            empty_body: "Create a project to attach existing Sessions, start new members, or manage the Master.",
        },
        Some(ProjectScreenTarget::Settings) => PageCopy {
            eyebrow: "Project coordination",
            title: "Project settings",
            empty_title: "No project yet",
            empty_body: "Create a project to configure concurrency, delegation rules, and notification recipients.",
        },
        Some(ProjectScreenTarget::SwarmBoard) => PageCopy {
            eyebrow: "Project coordination",
            title: "Swarm board",
            empty_title: "No project yet",
            empty_body: "Create a project to inspect Swarm board lanes, owners, handoffs, and pending requests.",
        },
    }
}

fn resolve_active_target(
    current: Option<ProjectScreenTarget>,
    jump: Option<ProjectScreenTarget>,
) -> Option<ProjectScreenTarget> {
    match jump {
        Some(ProjectScreenTarget::NewProject | ProjectScreenTarget::Overview) => None,
        Some(target) => Some(target),
        None => current,
    }
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            jump,
            state,
            submit,
            palette,
        } = self;
        let ready = state.connection.revision().is_some();
        let creating = window.use_keyed_state("projects-create-open", cx, |_, _| false);
        let active_target = window.use_keyed_state("projects-active-target", cx, |_, _| {
            Option::<ProjectScreenTarget>::None
        });
        let applied_target = window.use_keyed_state("projects-applied-target", cx, |_, _| {
            Option::<ProjectScreenTarget>::None
        });
        let view_mode =
            window.use_keyed_state("projects-view-mode", cx, |_, _| Option::<bool>::None);
        let seen_overview_epoch = window.use_keyed_state("projects-overview-epoch", cx, |_, _| {
            state.project_home.overview_epoch
        });
        if *seen_overview_epoch.read(cx) != state.project_home.overview_epoch {
            seen_overview_epoch.update(cx, |epoch, _| {
                *epoch = state.project_home.overview_epoch;
            });
            view_mode.update(cx, |slot, _| {
                *slot = None;
            });
        }
        if let Some(target) = jump {
            let want_create = target == ProjectScreenTarget::NewProject;
            creating.update(cx, |open, _| {
                *open = want_create;
            });
            let next_target = resolve_active_target(*active_target.read(cx), Some(target));
            active_target.update(cx, |slot, _| {
                *slot = next_target;
            });
            match target {
                ProjectScreenTarget::Overview => {
                    view_mode.update(cx, |slot, _| {
                        *slot = Some(true);
                    });
                }
                ProjectScreenTarget::Home
                | ProjectScreenTarget::Members
                | ProjectScreenTarget::Settings
                | ProjectScreenTarget::SwarmBoard => {
                    view_mode.update(cx, |slot, _| {
                        *slot = Some(false);
                    });
                }
                ProjectScreenTarget::NewProject => {}
            }
        }
        let show_overview = view_mode.read(cx).unwrap_or(state.project_home.overview);
        let open = *creating.read(cx);
        let current_target = *active_target.read(cx);
        let effective_target = if open {
            Some(ProjectScreenTarget::NewProject)
        } else if show_overview {
            Some(ProjectScreenTarget::Overview)
        } else if let Some((projects, revision)) =
            crate::view::displayable_at(&state.projects, &state.connection)
                .filter(|(projects, _)| !projects.is_empty())
        {
            if let Some(target) = jump {
                Some(target)
            } else if let Some(selected) = crate::project_home::selected_group(&state, projects) {
                let board_matches = revision
                    .filter(|_| state.project_home.catalog_error.is_none())
                    .is_some_and(|rev| {
                        state.project_board.as_ref().is_some_and(|board| {
                            board.open
                                && board.target.revision == rev
                                && board.target.group_id == selected.id
                                && board.target.group_revision == selected.revision
                        })
                    });
                let settings_open = *window
                    .use_keyed_state(
                        format!("project-settings-open-{}", selected.id),
                        cx,
                        |_, _| false,
                    )
                    .read(cx);
                let roster_open = *window
                    .use_keyed_state(
                        format!("project-roster-open-{}", selected.id),
                        cx,
                        |_, _| false,
                    )
                    .read(cx);
                if board_matches {
                    Some(ProjectScreenTarget::SwarmBoard)
                } else if settings_open {
                    Some(ProjectScreenTarget::Settings)
                } else if roster_open {
                    Some(ProjectScreenTarget::Members)
                } else {
                    current_target
                }
            } else {
                current_target
            }
        } else {
            current_target
        };
        let copy = page_copy(if v3::covers(current_target) && !open && !show_overview {
            current_target
        } else {
            effective_target
        });
        let refresh = {
            let submit = submit.clone();
            desk::pill(
                "projects-refresh".into(),
                "Refresh",
                Tone::Quiet,
                32.,
                palette,
                Rc::new(move || submit(Intent::RefreshProjectHome)),
            )
            .when(!ready, |button| button.opacity(0.55))
        };
        let new_project = {
            let creating = creating.clone();
            let active_target = active_target.clone();
            desk::pill_with_context(
                "projects-new".into(),
                "New project",
                Tone::Primary,
                32.,
                palette,
                Rc::new(move |cx| {
                    creating.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                    active_target.update(cx, |slot, _| {
                        *slot = None;
                    });
                }),
            )
            .when(!ready, |button| button.opacity(0.55))
        };
        let short = window.viewport_size().height <= px(725.);
        let subpage = v3::covers(current_target)
            || !matches!(effective_target, None | Some(ProjectScreenTarget::Overview));
        let displayable = crate::view::displayable_at(&state.projects, &state.connection);
        let reconnecting = matches!(displayable, Some((_, None)));
        let failure = state.project_changes.failure.as_deref().map(|text| {
            div()
                .id("project-change-failure")
                .debug_selector(|| "project-change-failure".into())
                .role(Role::Alert)
                .text_size(px(12.))
                .text_color(rgb(palette.danger_ink))
                .child(crate::view::safe_text(text))
        });
        let stop = state
            .project_changes
            .stoppable
            .clone()
            .filter(|_| {
                state
                    .project_changes
                    .failure
                    .as_deref()
                    .is_some_and(|text| text.contains("Stop and remove"))
            })
            .zip(state.connection.revision().filter(|_| !state.project_busy))
            .map(|((project, session_id), revision)| {
                let send = submit.clone();
                desk::pill(
                    "project-stop-and-remove".into(),
                    "Stop and remove",
                    Tone::Quiet,
                    32.,
                    palette,
                    Rc::new(move || {
                        send(Intent::ChangeMember {
                            revision,
                            change: ui::MemberChange::StopAndDetach {
                                project: project.clone(),
                                session_id: session_id.clone(),
                            },
                        });
                    }),
                )
            });
        let held = reconnecting.then(|| {
            div()
                .id("project-reconnecting")
                .debug_selector(|| "project-reconnecting".into())
                .role(Role::Status)
                .aria_label("Reconnecting. Project changes are off.")
                .text_size(px(12.))
                .text_color(rgb(palette.warning_ink))
                .child("Reconnecting")
        });
        let more = window.use_keyed_state("projects-more-open", cx, |_, _| false);
        let more_open = *more.read(cx);
        let head = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .flex_none()
            .pb(px(if short { 8. } else { 16. }))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .id("projects-page-heading")
                    .debug_selector(|| "projects-page-heading".into())
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(copy.title.to_owned())
                    .flex_1()
                    .min_w_0()
                    .child(desk::page_title(copy.eyebrow, copy.title, palette)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_4()
                    .children(held)
                    .when(subpage, |actions| {
                        let more = more.clone();
                        actions.child(
                            desk::pill_with_context(
                                "projects-more".into(),
                                "⌘",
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
                            .aria_label("More"),
                        )
                    })
                    .when(!subpage || more_open, |actions| {
                        actions.child(refresh).child(new_project)
                    }),
            );
        let form = open.then(|| {
            if ready || displayable.is_some() {
                let shown = (active_target.clone(), view_mode.clone());
                create::create_form(&state, &submit, &creating, shown, palette, window, cx)
                    .into_any_element()
            } else {
                disconnected_create_card(&creating, palette).into_any_element()
            }
        });
        let body = match crate::view::displayable_at(&state.projects, &state.connection) {
            _ if open => div().into_any_element(),
            Some((projects, revision)) if !projects.is_empty() && show_overview => {
                overview::render(
                    overview::OverviewContext {
                        state: &state,
                        projects,
                        revision,
                        view_mode: &view_mode,
                        active_target: &active_target,
                        submit: &submit,
                        palette,
                    },
                    window,
                    cx,
                )
                .into_any_element()
            }
            Some((projects, revision)) if !projects.is_empty() => {
                let jump_for_detail = jump.or_else(|| {
                    let next = current_target?;
                    (*applied_target.read(cx) != Some(next)).then_some(next)
                });
                if let Some(applied) = jump_for_detail {
                    applied_target.update(cx, |slot, _| {
                        *slot = Some(applied);
                    });
                }
                let full = register(
                    &state,
                    projects,
                    revision,
                    jump_for_detail,
                    &active_target,
                    &submit,
                    palette,
                    window,
                    cx,
                );
                let shown_revision = revision.or(match &state.projects {
                    ui::Read::Ready(read) => Some(read.revision),
                    _ => None,
                });
                match (
                    current_target.filter(|_| v3::covers(current_target) && !more_open),
                    crate::project_home::selected_group(&state, projects),
                    shown_revision,
                ) {
                    (Some(screen), Some(project), Some(revision)) => {
                        let change = state
                            .connection
                            .revision()
                            .filter(|current| *current == revision && !state.project_busy);
                        if screen == ProjectScreenTarget::Home && change.is_some() {
                            let target = ProjectBoardTarget {
                                revision,
                                group_id: project.id.clone(),
                                group_revision: project.revision,
                            };
                            let asked = window.use_keyed_state(
                                SharedString::from(format!(
                                    "project-home-board-{}-{revision}-{}",
                                    project.id, project.revision
                                )),
                                cx,
                                |_, _| false,
                            );
                            if !*asked.read(cx)
                                && state
                                    .project_board
                                    .as_ref()
                                    .is_none_or(|board| board.target != target)
                            {
                                asked.update(cx, |asked, _| *asked = true);
                                submit(Intent::ReadProjectBoard(target));
                            }
                        }
                        let adding = window.use_keyed_state(
                            SharedString::from(format!("project-v3-adding-{}", project.id)),
                            cx,
                            |_, _| None,
                        );
                        let add_panel = members_v3::add_panel(
                            &state, project, change, &adding, &submit, palette, window, cx,
                        );
                        let inbox_open = window.use_keyed_state(
                            SharedString::from(format!("project-v3-inbox-{}", project.id)),
                            cx,
                            |_, _| false,
                        );
                        let show_inbox = *inbox_open.read(cx);
                        let settings_panel = (screen == ProjectScreenTarget::Settings).then(|| {
                            settings_v3::panel(
                                &state,
                                project,
                                change,
                                &active_target,
                                &submit,
                                palette,
                                window,
                                cx,
                            )
                        });
                        v3::Subpage {
                            state: &state,
                            project,
                            revision,
                            change,
                            active_target: &active_target,
                            submit: &submit,
                            palette,
                            adding,
                            add_panel,
                            inbox_open,
                            show_inbox,
                            settings_panel,
                        }
                        .render(screen)
                        .into_any_element()
                    }
                    _ => full.into_any_element(),
                }
            }
            Some(_) => empty_state(copy, effective_target, &creating, &active_target, palette),
            None => match &state.projects {
                Read::Loading => message("Loading Projects…", palette),
                Read::Failed(error) => message(&crate::view::safe_text(error), palette),
                _ => message("Projects unavailable.", palette),
            },
        };
        div()
            .id("workspace-rows")
            .role(Role::Group)
            .aria_label(copy.title.to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(if short { 8. } else { 16. }))
            .pt(px(if short { 8. } else { 24. }))
            .pb(px(if short { 8. } else { 16. }))
            .child(head)
            .children(failure)
            .children(stop)
            .children(form)
            .child(body)
    }
}

fn disconnected_create_card(creating: &Entity<bool>, palette: ShellPalette) -> Stateful<Div> {
    let cancel = {
        let creating = creating.clone();
        desk::pill_with_context(
            "projects-create-cancel".into(),
            "Cancel",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                creating.update(cx, |open, cx| {
                    *open = false;
                    cx.notify();
                })
            }),
        )
    };
    desk::sheet_card(palette)
        .debug_selector(|| "projects-create-form".into())
        .id("projects-create-form")
        .role(Role::Group)
        .aria_label("New project")
        .gap_3()
        .p_5()
        .child(desk::stat_label("New project", palette))
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(rgb(palette.secondary_ink))
                .child("Connect to a machine before creating a Project."),
        )
        .child(div().flex().gap_2().child(cancel))
}

fn empty_state(
    copy: PageCopy,
    target: Option<ProjectScreenTarget>,
    creating: &Entity<bool>,
    active_target: &Entity<Option<ProjectScreenTarget>>,
    palette: ShellPalette,
) -> AnyElement {
    let show_back = matches!(
        target,
        Some(
            ProjectScreenTarget::Home
                | ProjectScreenTarget::Members
                | ProjectScreenTarget::Settings
                | ProjectScreenTarget::SwarmBoard
        )
    );
    let back = show_back.then(|| {
        let creating = creating.clone();
        let active_target = active_target.clone();
        desk::pill_with_context(
            "projects-empty-back".into(),
            "Back to Projects",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                creating.update(cx, |open, _| *open = false);
                active_target.update(cx, |slot, cx| {
                    *slot = None;
                    cx.notify();
                });
            }),
        )
        .debug_selector(|| "projects-empty-back".into())
    });
    desk::sheet_card(palette)
        .id("projects-empty-state")
        .debug_selector(|| "projects-empty-state".into())
        .role(Role::Group)
        .aria_label(copy.empty_title.to_owned())
        .items_start()
        .gap_3()
        .p_6()
        .child(
            div()
                .id("projects-empty-heading")
                .role(Role::Heading)
                .aria_level(2)
                .font_family(desk::SERIF)
                .text_size(px(20.))
                .line_height(px(28.))
                .font_weight(FontWeight::NORMAL)
                .text_color(rgb(palette.ink))
                .child(copy.empty_title.to_owned()),
        )
        .child(
            div()
                .id("projects-empty-body")
                .role(Role::Group)
                .aria_label(copy.empty_body.to_owned())
                .max_w(px(560.))
                .text_size(px(14.))
                .line_height(px(22.))
                .text_color(rgb(palette.secondary_ink))
                .child(copy.empty_body.to_owned()),
        )
        .children(back)
        .into_any_element()
}

fn create_intent(
    revision: Option<u64>,
    name: &str,
    directory: &str,
    outcome: &str,
    master_session_id: Option<&str>,
) -> Result<Intent, &'static str> {
    let revision = revision.ok_or("Connect to a machine before creating a Project.")?;
    let (name, directory) = (name.trim(), directory.trim());
    if name.is_empty() {
        return Err("Enter a project name.");
    }
    if directory.is_empty() && master_session_id.is_none() {
        return Err("Enter a directory for the master Session.");
    }
    let outcome = crate::members::parse_project_outcome(outcome)?;
    Ok(Intent::CreateProject {
        revision,
        name: name.to_owned(),
        directory: directory.to_owned(),
        outcome,
        master_session_id: master_session_id.map(str::to_owned),
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct LoadedProjectSettings {
    loaded: bool,
    concurrency: Option<u64>,
    categories: Vec<DecisionCategory>,
    has_delegation: bool,
}

fn project_settings_from_workspace(state: &ui::State, group_id: &str) -> LoadedProjectSettings {
    let Some((rows, _)) = crate::view::displayable_at(&state.workspace, &state.connection) else {
        return LoadedProjectSettings::default();
    };
    let Some(group) = rows.iter().find_map(|row| match &row.details {
        DisplayValue::Fields(fields)
            if matches!(fields.get("id"), Some(DisplayValue::Text(id)) if id == group_id) =>
        {
            Some(fields)
        }
        _ => None,
    }) else {
        return LoadedProjectSettings::default();
    };
    let Some(DisplayValue::Fields(settings)) = group.get("settings") else {
        return LoadedProjectSettings::default();
    };
    let concurrency = match settings.get("concurrency") {
        Some(DisplayValue::Number(value)) if *value >= 1. && value.is_finite() => {
            Some(*value as u64)
        }
        _ => None,
    };
    let (has_delegation, categories) = match settings.get("delegatedDecisions") {
        Some(DisplayValue::Fields(delegated)) => {
            let categories = match delegated.get("categories") {
                Some(DisplayValue::List(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        DisplayValue::Text(text) => match text.as_str() {
                            "permission" => Some(DecisionCategory::Permission),
                            "question" => Some(DecisionCategory::Question),
                            "review" => Some(DecisionCategory::Review),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            (true, categories)
        }
        _ => (false, Vec::new()),
    };
    LoadedProjectSettings {
        loaded: true,
        concurrency,
        categories,
        has_delegation,
    }
}

fn update_name_intent(revision: Option<u64>, project_id: &str, name: &str) -> Option<Intent> {
    let trimmed = name.trim();
    (!trimmed.is_empty()).then_some(Intent::UpdateProject {
        revision: revision?,
        project: project_id.to_owned(),
        name: Some(trimmed.to_owned()),
        master_session_id: None,
        members: None,
        concurrency: None,
        delegated_decisions: None,
    })
}

fn concurrency_intent(revision: Option<u64>, project_id: &str, raw: &str) -> Option<Intent> {
    let trimmed = raw.trim();
    let concurrency = if trimmed.is_empty() {
        Concurrency::Unlimited
    } else {
        let parsed: u64 = trimmed.parse().ok()?;
        if parsed == 0 {
            return None;
        }
        Concurrency::Limit(parsed)
    };
    Some(Intent::UpdateProject {
        revision: revision?,
        project: project_id.to_owned(),
        name: None,
        master_session_id: None,
        members: None,
        concurrency: Some(concurrency),
        delegated_decisions: None,
    })
}

fn change_master_intent(
    revision: Option<u64>,
    project: &ui::ProjectGroup,
    new_master_id: &str,
) -> Option<Intent> {
    if new_master_id == project.master.session_id
        || !project
            .members
            .iter()
            .any(|member| member.session_id == new_master_id)
    {
        return None;
    }
    let mut members = Vec::with_capacity(project.members.len());
    members.push(project.master.session_id.clone());
    members.extend(
        project
            .members
            .iter()
            .filter(|member| member.session_id != new_master_id)
            .map(|member| member.session_id.clone()),
    );
    Some(Intent::UpdateProject {
        revision: revision?,
        project: project.id.clone(),
        name: None,
        master_session_id: Some(new_master_id.to_owned()),
        members: Some(members),
        concurrency: None,
        delegated_decisions: None,
    })
}

pub(super) fn message(text: &str, palette: ShellPalette) -> AnyElement {
    div()
        .text_size(px(14.))
        .line_height(px(22.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.to_owned())
        .into_any_element()
}

fn tally(project: &ui::ProjectGroup) -> String {
    let all = std::iter::once(&project.master).chain(&project.members);
    let states: Vec<&str> = all.map(|participant| participant.state.as_str()).collect();
    let mut parts: Vec<String> = ["running", "waiting", "failed"]
        .into_iter()
        .filter_map(|name| {
            let count = states.iter().filter(|state| **state == name).count();
            (count > 0).then(|| format!("{count} {name}"))
        })
        .collect();
    parts.push(match states.len() {
        1 => "1 Session".to_owned(),
        count => format!("{count} Sessions"),
    });
    parts.join(" · ")
}

fn participant_status(state: &str) -> Status {
    match state {
        "running" => Status::Running,
        "waiting" => Status::Waiting,
        "failed" => Status::Failed,
        _ => Status::Quiet,
    }
}

#[allow(clippy::too_many_arguments)]
fn register(
    state: &ui::State,
    projects: &[ui::ProjectGroup],
    revision: Option<u64>,
    jump: Option<ProjectScreenTarget>,
    active_target: &Entity<Option<ProjectScreenTarget>>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let visible_projects: Vec<&ui::ProjectGroup> = projects
        .iter()
        .filter(|project| !state.project_home.controls.is_removed(&project.id))
        .collect();
    let removed_projects: Vec<&ui::ProjectGroup> = projects
        .iter()
        .filter(|project| state.project_home.controls.is_removed(&project.id))
        .collect();
    let initial_selected = crate::project_home::selected_group(state, projects)
        .filter(|group| !state.project_home.controls.is_removed(&group.id))
        .or_else(|| visible_projects.first().copied())
        .map(|group| group.id.clone());
    let list = desk::MasterList::with_initial(
        "projects",
        visible_projects
            .iter()
            .map(|project| project.id.clone())
            .collect(),
        initial_selected,
        window,
        cx,
    );
    let select = {
        let submit = submit.clone();
        Rc::new(move |id: &str| submit(Intent::SelectProject(id.to_owned())))
    };
    let scroll = window
        .use_keyed_state("projects-register-offset", cx, |_, _| {
            gpui::ScrollHandle::new()
        })
        .read(cx)
        .clone();
    let rows = visible_projects.iter().enumerate().map(|(index, project)| {
        let selected = index == list.selected;
        let name = crate::view::safe_text(&project.name);
        let sessions = 1 + project.members.len();
        let session_label = match sessions {
            1 => "1 Session".to_owned(),
            count => format!("{count} Sessions"),
        };
        let summary_label = match state.project_home.controls.work_for(state, project) {
            Some(read) if read.work.value.is_some() => {
                let running = read
                    .work
                    .value
                    .as_ref()
                    .map_or(0, crate::project_home::controls::ProjectWork::running_count);
                format!("{session_label} · {running} running")
            }
            Some(read) if read.work.error.is_some() => {
                format!("{session_label} · counts unavailable")
            }
            _ => session_label,
        };
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(desk::SERIF)
                            .text_size(px(15.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgb(palette.ink))
                            .child(name.clone()),
                    )
                    .child(project_status(project, palette)),
            )
            .child(master_line(project, palette))
            .child(
                desk::tabular(
                    div()
                        .pt_1()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(palette.secondary_ink)),
                )
                .child(summary_label),
            );
        super::action_button_with_context(
            format!("project-row-{}", project.id),
            body,
            format!("Project {name}"),
            Some(selected),
            list.select_and_notify(index, Some(select.clone())),
        )
        .track_focus(&list.focus[index])
        .w_full()
        .px_3()
        .py_2()
        .rounded_none()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .when(selected, |row| {
            row.bg(rgb(palette.selected))
                .pl(px(9.))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
    });
    let restore_footer = (!removed_projects.is_empty()).then(|| {
        let pills = removed_projects.iter().map(|project| {
            let submit = submit.clone();
            let id = project.id.clone();
            let label = format!("Restore {}", crate::view::safe_text(&project.name));
            let selector = format!("project-restore-{}", project.id);
            desk::pill(
                selector.clone(),
                &label,
                Tone::Quiet,
                28.,
                palette,
                Rc::new(move || submit(Intent::RestoreProjectFromList(id.clone()))),
            )
            .debug_selector(move || selector)
        });
        div()
            .id("projects-removed-footer")
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_3()
            .border_t_1()
            .border_color(rgb(palette.divider))
            .child(desk::stat_label("Removed from list", palette))
            .child(div().flex().flex_wrap().gap_2().children(pills))
    });
    let list_column = div()
        .id("projects-register")
        .debug_selector(|| "projects-register".into())
        .role(Role::List)
        .aria_label("Projects")
        .w(if window.viewport_size().width < px(1200.) {
            px(236.)
        } else {
            px(292.)
        })
        .bg(rgb(palette.chrome))
        .border_r_1()
        .border_color(rgb(palette.divider))
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .min_h_0()
        .on_key_down(list.on_key_and_notify(Some(select.clone()), Some(scroll.clone())))
        .child(
            div()
                .flex()
                .justify_between()
                .px_3()
                .py_3()
                .child(desk::stat_label(
                    &format!("Register ({})", visible_projects.len()),
                    palette,
                ))
                .child(desk::stat_label(
                    &format!(
                        "{} active",
                        visible_projects
                            .iter()
                            .filter(|project| project.active)
                            .count()
                    ),
                    palette,
                )),
        )
        .child(
            div()
                .id("projects-register-list")
                .flex()
                .flex_1()
                .min_h_0()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .children(restore_footer);
    let detail = visible_projects
        .get(list.selected)
        .copied()
        .map(|project| {
            detail(
                state,
                project,
                revision,
                jump,
                active_target,
                submit,
                palette,
                window,
                cx,
            )
        })
        .map(IntoElement::into_any_element)
        .or_else(|| {
            (!removed_projects.is_empty()).then(|| {
                desk::sheet_card(palette)
                    .id("projects-all-removed")
                    .flex_1()
                    .p_6()
                    .gap_2()
                    .child(desk::stat_label("Projects removed from list", palette))
                    .child(message(
                        "Removed projects keep their files and stopped state. Use Restore in the register to show them again.",
                        palette,
                    ))
                    .into_any_element()
            })
        });
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .gap_4()
        .child(list_column)
        .children(detail)
}

fn project_status(project: &ui::ProjectGroup, palette: ShellPalette) -> Div {
    if project.active {
        desk::status_label("active", Status::Done, palette)
    } else {
        desk::status_label("paused", Status::Quiet, palette)
    }
}

fn master_line(project: &ui::ProjectGroup, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .font_family(MONO)
        .text_size(px(12.5))
        .font_weight(FontWeight::NORMAL)
        .text_color(rgb(palette.secondary_ink))
        .child(
            div()
                .text_size(px(9.))
                .text_color(rgb(palette.current_ink))
                .child("◆"),
        )
        .child("master:")
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(palette.ink))
                .child(crate::view::safe_text(&project.master.title)),
        )
}

#[allow(clippy::too_many_arguments)]
fn detail(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    jump: Option<ProjectScreenTarget>,
    active_target: &Entity<Option<ProjectScreenTarget>>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let revision = revision.filter(|_| state.project_home.catalog_error.is_none());
    let target = revision.map(|revision| ProjectBoardTarget {
        revision,
        group_id: project.id.clone(),
        group_revision: project.revision,
    });
    let board = target.as_ref().and_then(|target| {
        state
            .project_board
            .as_ref()
            .filter(|board| board.open && &board.target == target)
    });
    let name = crate::view::safe_text(&project.name);
    let roster =
        window.use_keyed_state(format!("project-roster-open-{}", project.id), cx, |_, _| {
            false
        });
    let settings_state = window.use_keyed_state(
        format!("project-settings-open-{}", project.id),
        cx,
        |_, _| false,
    );
    if let Some(jump_target) = jump {
        match jump_target {
            ProjectScreenTarget::Home | ProjectScreenTarget::Overview => {
                roster.update(cx, |open, _| *open = false);
                settings_state.update(cx, |open, _| *open = false);
                if let (Some(_), Some(target)) = (board, &target) {
                    submit(Intent::ToggleProjectBoard(target.clone()));
                }
            }
            ProjectScreenTarget::Members => {
                roster.update(cx, |open, _| *open = true);
                settings_state.update(cx, |open, _| *open = false);
                if let (Some(_), Some(target)) = (board, &target) {
                    submit(Intent::ToggleProjectBoard(target.clone()));
                }
            }
            ProjectScreenTarget::Settings => {
                roster.update(cx, |open, _| *open = false);
                settings_state.update(cx, |open, _| *open = true);
                if let (Some(_), Some(target)) = (board, &target) {
                    submit(Intent::ToggleProjectBoard(target.clone()));
                }
            }
            ProjectScreenTarget::SwarmBoard => {
                roster.update(cx, |open, _| *open = false);
                settings_state.update(cx, |open, _| *open = false);
                if board.is_none()
                    && let Some(target) = &target
                {
                    submit(Intent::ToggleProjectBoard(target.clone()));
                }
            }
            ProjectScreenTarget::NewProject => {}
        }
    }
    let roster_open = *roster.read(cx);
    let settings_open = *settings_state.read(cx);
    let want_board = *active_target.read(cx) == Some(ProjectScreenTarget::SwarmBoard)
        || jump == Some(ProjectScreenTarget::SwarmBoard);
    let board_control = {
        let submit = submit.clone();
        let target = target.clone();
        let active_target = active_target.clone();
        let board_missing = board.is_none();
        let open = !board_missing || want_board;
        disclosure(
            format!("project-board-{}", project.id),
            "Swarm board",
            open,
            target.is_some() || want_board,
            palette,
            Rc::new(move |cx| {
                if want_board && board_missing {
                    active_target.update(cx, |slot, cx| {
                        *slot = None;
                        cx.notify();
                    });
                }
                if let Some(target) = &target {
                    submit(Intent::ToggleProjectBoard(target.clone()));
                }
            }),
        )
    };
    let can_toggle_roster = board.is_none();
    let roster_control = disclosure(
        format!("project-sessions-{}", project.id),
        "Project Sessions",
        roster_open && !settings_open && can_toggle_roster && !want_board,
        can_toggle_roster,
        palette,
        {
            let settings_state = settings_state.clone();
            let roster = roster.clone();
            let active_target = active_target.clone();
            Rc::new(move |cx| {
                if can_toggle_roster {
                    active_target.update(cx, |slot, _| {
                        if *slot == Some(ProjectScreenTarget::SwarmBoard) {
                            *slot = None;
                        }
                    });
                    roster.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                    settings_state.update(cx, |open, _| {
                        *open = false;
                    });
                }
            })
        },
    );
    let settings_control = disclosure(
        format!("project-settings-{}", project.id),
        "Settings",
        settings_open && can_toggle_roster && !want_board,
        can_toggle_roster,
        palette,
        {
            let roster = roster.clone();
            let settings_state = settings_state.clone();
            let active_target = active_target.clone();
            Rc::new(move |cx| {
                if can_toggle_roster {
                    active_target.update(cx, |slot, _| {
                        if *slot == Some(ProjectScreenTarget::SwarmBoard) {
                            *slot = None;
                        }
                    });
                    settings_state.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                    roster.update(cx, |open, _| {
                        *open = false;
                    });
                }
            })
        },
    );
    let (mode, content) = if let (Some(board), Some(board_target)) = (board, target.clone()) {
        (
            "execution",
            match &board.read {
                Read::Loading => message("Loading Swarm board…", palette),
                Read::Failed(error) => {
                    let action = submit.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .items_start()
                        .child(message(&crate::view::safe_text(error), palette))
                        .child(desk::pill(
                            format!("retry-project-board-{}", project.id),
                            "Retry Swarm board",
                            Tone::Quiet,
                            32.,
                            palette,
                            Rc::new(move || {
                                action(Intent::RetryProjectBoard(board_target.clone()))
                            }),
                        ))
                        .into_any_element()
                }
                Read::Ready(board) => {
                    board_rows(board, project, revision, submit, palette, window, cx)
                        .into_any_element()
                }
                Read::Unavailable => message("Swarm board unavailable.", palette),
            },
        )
    } else if want_board {
        (
            "execution",
            if target.is_none() {
                div()
                    .id("project-board-stale")
                    .debug_selector(|| "project-board-stale".into())
                    .child(message(
                        "Swarm board unavailable while disconnected or stale.",
                        palette,
                    ))
                    .into_any_element()
            } else {
                div()
                    .id("project-board-loading")
                    .debug_selector(|| "project-board-loading".into())
                    .child(message("Loading Swarm board…", palette))
                    .into_any_element()
            },
        )
    } else if settings_open {
        (
            "settings",
            project_settings(
                state,
                project,
                revision,
                &roster,
                &settings_state,
                submit,
                palette,
                window,
                cx,
            )
            .into_any_element(),
        )
    } else if roster_open {
        (
            "sessions",
            project_sessions(
                state, project, revision, &roster, submit, palette, window, cx,
            )
            .into_any_element(),
        )
    } else {
        (
            "home",
            home_reading_track(
                state,
                project,
                revision,
                target,
                &roster,
                &settings_state,
                submit,
                palette,
                window.viewport_size().height <= px(725.),
            )
            .into_any_element(),
        )
    };
    let detail_id = format!("project-detail-{}", project.id);
    let scroll_id = format!("project-{mode}-scroll");
    let scroll = window
        .use_keyed_state(
            format!("project-{mode}-offset-{}", project.id),
            cx,
            |_, _| gpui::ScrollHandle::new(),
        )
        .read(cx)
        .clone();
    let narrow = window.viewport_size().width < px(1200.);
    let work_read = state.project_home.controls.work_for(state, project);
    let control_pending = state.project_home.controls.pending.contains(&project.id);
    let can_restart = state.project_home.controls.can_restart(state, project);
    let control_error = state.project_home.controls.errors.get(&project.id).cloned();
    let running_badge = work_read.and_then(|read| {
        let selector = format!("project-running-count-{}", project.id);
        if let Some(work) = &read.work.value {
            let label = work.running_label();
            Some(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector)
                    .child(desk::status_label(
                        &label,
                        if work.running_count() > 0 {
                            Status::Done
                        } else {
                            Status::Quiet
                        },
                        palette,
                    )),
            )
        } else if read.work.error.is_some() {
            Some(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector)
                    .child(desk::status_label(
                        "counts unavailable",
                        Status::Quiet,
                        palette,
                    )),
            )
        } else {
            None
        }
    });
    let stop_control = {
        let submit = submit.clone();
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let selector = format!("project-stop-{}", project.id);
        let enabled = revision.is_some() && !control_pending;
        desk::pill(
            selector.clone(),
            "Stop tasks",
            Tone::Danger,
            30.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision
                    && !control_pending
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: crate::project_home::controls::ProjectTaskAction::Stop,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(!enabled, |button| button.opacity(0.55))
    };
    let restart_control = {
        let submit = submit.clone();
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let selector = format!("project-restart-{}", project.id);
        let enabled = revision.is_some() && can_restart;
        desk::pill(
            selector.clone(),
            "Restart tasks",
            Tone::Quiet,
            30.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision
                    && can_restart
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: crate::project_home::controls::ProjectTaskAction::Restart,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(!enabled, |button| button.opacity(0.55))
    };
    let remove_control = {
        let submit = submit.clone();
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let selector = format!("project-remove-list-{}", project.id);
        let enabled = revision.is_some() && !control_pending;
        desk::pill(
            selector.clone(),
            "Remove from list",
            Tone::Quiet,
            30.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision
                    && !control_pending
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: crate::project_home::controls::ProjectTaskAction::Remove,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(!enabled, |button| button.opacity(0.55))
    };
    let view_mode = window.use_keyed_state("projects-view-mode", cx, |_, _| Option::<bool>::None);
    let back_overview_control = {
        let view_mode = view_mode.clone();
        desk::pill_with_context(
            "project-back-overview".into(),
            "All projects",
            Tone::Quiet,
            30.,
            palette,
            Rc::new(move |cx| {
                view_mode.update(cx, |slot, cx| {
                    *slot = Some(true);
                    cx.notify();
                });
            }),
        )
        .debug_selector(|| "project-back-overview".into())
    };
    let team_control = {
        let submit = submit.clone();
        let group_id = project.id.clone();
        let work = work_read.and_then(|read| read.work.value.as_ref());
        let root_session_id = crate::project_home::controls::preferred_team_root(project, work);
        let selector = format!("project-open-team-{}", project.id);
        desk::pill(
            selector.clone(),
            "View team",
            Tone::Quiet,
            30.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision {
                    submit(Intent::OpenProjectTeam {
                        revision: rev,
                        group_id: group_id.clone(),
                        root_session_id: root_session_id.clone(),
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(revision.is_none(), |button| button.opacity(0.55))
    };
    desk::sheet_card(palette)
        .id(detail_id.clone())
        .scene_probe(&detail_id)
        .debug_selector(move || detail_id)
        .role(Role::Group)
        .aria_label(format!("Project {name}"))
        .flex_1()
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_none()
                .px(if narrow { px(20.) } else { px(28.) })
                .py(px(if window.viewport_size().height <= px(725.) {
                    6.
                } else {
                    12.
                }))
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .min_w_0()
                        .child(
                            div()
                                .id("project-title")
                                .role(Role::Heading)
                                .aria_level(2)
                                .min_w_0()
                                .font_family(desk::SERIF)
                                .text_size(px(22.))
                                .line_height(px(30.))
                                .text_color(rgb(palette.ink))
                                .child(name),
                        )
                        .child(project_status(project, palette))
                        .children(running_badge),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(back_overview_control)
                        .child(team_control)
                        .child(stop_control)
                        .child(restart_control)
                        .child(remove_control)
                        .child(roster_control)
                        .child(settings_control)
                        .child(board_control),
                ),
        )
        .when_some(control_error, |card, error| {
            let selector = format!("project-control-error-{}", project.id);
            card.child(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector)
                    .role(Role::Alert)
                    .px(if narrow { px(20.) } else { px(28.) })
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .text_size(px(12.5))
                    .text_color(rgb(palette.danger_ink))
                    .child(crate::view::safe_text(&error)),
            )
        })
        .child(
            div()
                .id(scroll_id.clone())
                .scene_probe(&scroll_id)
                .debug_selector(move || scroll_id)
                .role(Role::Group)
                .aria_label(match mode {
                    "home" => "Project home",
                    "sessions" => "Project Sessions",
                    "settings" => "Project settings",
                    _ => "Project execution details",
                })
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .focusable()
                .tab_stop(true)
                .focus_visible(move |style| style.shadow(crate::gpui_host::shell::glow(palette)))
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let mut offset = scroll.offset();
                    let step = scroll.bounds().size.height - px(24.);
                    match event.keystroke.key.as_str() {
                        "pageup" => offset.y += step,
                        "pagedown" => offset.y -= step,
                        "home" => offset.y = px(0.),
                        "end" => offset.y = -scroll.max_offset().y,
                        _ => return,
                    }
                    scroll.set_offset(offset);
                    window.refresh();
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .min_w_0()
                        .px(if narrow { px(20.) } else { px(28.) })
                        .py_4()
                        .child(content),
                ),
        )
}

fn disclosure(
    id: String,
    label: &str,
    open: bool,
    available: bool,
    palette: ShellPalette,
    activate: Rc<dyn Fn(&mut App)>,
) -> Stateful<Div> {
    super::action_button_with_context(
        id,
        div()
            .flex()
            .gap_1()
            .items_center()
            .child(desk::glyph(
                if open {
                    desk::Glyph::ChevronDown
                } else {
                    desk::Glyph::ChevronRight
                },
                palette.current_ink,
            ))
            .child(label.to_owned()),
        if available {
            label.to_owned()
        } else {
            format!("{label}, unavailable")
        },
        None,
        activate,
    )
    .aria_expanded(open)
    .flex_none()
    .flex()
    .items_center()
    .h(px(32.))
    .px_2()
    .py_0()
    .text_size(px(13.))
    .text_color(rgb(if available {
        palette.current_ink
    } else {
        palette.tertiary_ink
    }))
    .when(available, |control| {
        control.hover(move |style| crate::gpui_host::shell::raise(style, palette))
    })
}

#[allow(clippy::too_many_arguments)]
fn home_reading_track(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    board_target: Option<ProjectBoardTarget>,
    roster: &Entity<bool>,
    settings_state: &Entity<bool>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    short: bool,
) -> Div {
    let projection = state.project_home.display(project);
    let brief = projection.and_then(|read| read.brief.value.as_ref());
    let inbox = projection.and_then(|read| read.inbox.value.as_ref());
    let active = projection.is_some_and(|read| !read.refreshing && read.target.matches(state));
    let inbox_revision =
        revision.filter(|_| active && projection.is_some_and(|read| read.inbox.error.is_none()));
    let brief_revision =
        revision.filter(|_| active && projection.is_some_and(|read| read.brief.error.is_none()));
    let retained = inbox.is_some() || brief.is_some();
    let error = state
        .project_home
        .catalog_error
        .as_ref()
        .or_else(|| projection.and_then(|read| read.brief.error.as_ref()))
        .or_else(|| projection.and_then(|read| read.inbox.error.as_ref()));
    let freshness = match (revision, active, retained, error) {
        (None, _, true, _) if state.connection.phase == ui::ConnectionPhase::Reconnecting => {
            "Reconnecting · showing last confirmed data"
        }
        (_, _, true, Some(_)) => "Read failed · showing last confirmed data",
        (_, _, false, Some(_)) => "Project information could not be read",
        (None, _, true, _) => "Read-only · showing last confirmed data",
        (_, false, true, _) => "Refreshing · showing last confirmed data",
        (Some(_), false, false, _) => "Loading Project home…",
        (None, _, false, _) => "Project information unavailable",
        (_, true, _, _) if brief.is_some_and(|brief| brief.truncated) => {
            "Reported snapshot · partial coverage"
        }
        _ => "Reported snapshot",
    };
    let next = if inbox.is_some_and(|entries| !entries.is_empty()) {
        "Review pending requests in the inbox."
    } else {
        brief.map_or("No next step available.", |brief| brief.next.as_str())
    };
    let conversation =
        revision.map(|revision| crate::project_home::Target::for_group(state, project, revision));
    let submit_conversation = submit.clone();
    let can_open_conversation = conversation.is_some();
    let conversation_control = desk::pill(
        format!("project-conversation-{}", project.master.session_id),
        "Open Master",
        Tone::Primary,
        34.,
        palette,
        Rc::new(move || {
            if let Some(target) = &conversation {
                submit_conversation(Intent::OpenProjectConversation(target.clone()));
            }
        }),
    )
    .when(!can_open_conversation, |button| {
        button
            .opacity(0.55)
            .aria_description("Unavailable until the Project is revalidated")
    });
    let outcome_title = format!(
        "{} · OUTCOME",
        crate::view::safe_text(&project.name).to_ascii_uppercase()
    );
    let mut outcome = home_section("outcome", &outcome_title, palette)
        .min_h(px(if short { 72. } else { 140. }))
        .justify_center()
        .px_6()
        .py(px(if short { 6. } else { 20. }))
        .border_1()
        .border_color(rgb(palette.divider))
        .rounded(px(12.))
        .bg(rgb(palette.recess));
    if let Some(note) = project.outcome.as_deref() {
        let continuity_note = match brief {
            Some(brief) if brief.outcome != "No outcome reported" => {
                crate::view::safe_text(&brief.outcome)
            }
            Some(_) => "No continuity outcome in this publication.".to_owned(),
            None => "Continuity outcome not confirmed.".to_owned(),
        };
        outcome = outcome
            .child(
                div()
                    .id("project-home-outcome-note")
                    .debug_selector(|| "project-home-outcome-note".into())
                    .font_family(desk::SERIF)
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .text_color(rgb(palette.ink))
                    .min_w_0()
                    .child(crate::view::safe_text(note)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .min_w_0()
                    .child(continuity_note),
            );
    } else {
        outcome = outcome.child(
            div()
                .font_family(desk::SERIF)
                .text_size(px(24.))
                .line_height(px(32.))
                .text_color(rgb(palette.ink))
                .min_w_0()
                .child(crate::view::safe_text(
                    brief.map_or("Outcome not available", |brief| brief.outcome.as_str()),
                )),
        );
    }
    let next = home_section("next", "Next", palette).child(home_text(next, palette.ink));
    let inbox_error = projection.and_then(|read| read.inbox.error.as_deref());
    let inbox_empty = if inbox.is_some() {
        "No pending requests reported."
    } else if inbox_error.is_some() {
        "Inbox unavailable."
    } else {
        "Pending requests not yet reported."
    };
    let members_btn = {
        let roster = roster.clone();
        let settings_state = settings_state.clone();
        desk::pill_with_context(
            format!("project-home-members-{}", project.id),
            "Members",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                roster.update(cx, |open, cx| {
                    *open = true;
                    cx.notify();
                });
                settings_state.update(cx, |open, _| *open = false);
            }),
        )
    };
    let settings_btn = {
        let roster = roster.clone();
        let settings_state = settings_state.clone();
        desk::pill_with_context(
            format!("project-home-settings-{}", project.id),
            "Settings",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                settings_state.update(cx, |open, cx| {
                    *open = true;
                    cx.notify();
                });
                roster.update(cx, |open, _| *open = false);
            }),
        )
    };
    let mut content = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(if short { 8. } else { 16. }))
        .child(
            div()
                .id("project-home-freshness")
                .scene_probe("project-home-freshness")
                .h(px(20.))
                .role(Role::Status)
                .child(desk::stat_label(freshness, palette)),
        )
        .child(outcome)
        .child(next)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(conversation_control)
                .child(members_btn)
                .child(settings_btn)
                .child(desk::stat_label("Master Session · Focus", palette)),
        )
        .child(entries_section(
            project,
            "inbox",
            "Inbox",
            inbox.map(Vec::as_slice),
            inbox_empty,
            inbox_revision,
            submit,
            palette,
        ));
    for (key, title) in [
        ("priorities", "Priorities & blocks"),
        ("responsibilities", "Responsibilities"),
        ("results", "Verified results"),
        ("decisions", "Recorded decisions"),
        ("provenance", "Context"),
    ] {
        let entries = brief
            .and_then(|brief| brief.sections.iter().find(|section| section.title == title))
            .map(|section| section.entries.as_slice());
        let empty = if brief.is_some() {
            "None reported."
        } else {
            "Not available without a Project snapshot."
        };
        let mut section = entries_section(
            project,
            key,
            title,
            entries,
            empty,
            brief_revision,
            submit,
            palette,
        );
        if key == "priorities" {
            let target = board_target.clone();
            let enabled = target.is_some();
            let submit_board = submit.clone();
            section = section.child(
                div().flex().pt_1().child(
                    desk::pill(
                        format!("project-home-open-board-{}", project.id),
                        "Open board",
                        Tone::Quiet,
                        30.,
                        palette,
                        Rc::new(move || {
                            if let Some(target) = &target {
                                submit_board(Intent::ToggleProjectBoard(target.clone()));
                            }
                        }),
                    )
                    .when(!enabled, |button| {
                        button
                            .opacity(0.55)
                            .aria_description("Unavailable until the Project is revalidated")
                    }),
                ),
            );
        }
        content = content.child(section);
    }
    content.when_some(error.or(state.connection.cause.as_ref()), |body, error| {
        let submit = submit.clone();
        body.child(
            div()
                .id("project-home-error")
                .scene_probe("project-home-error")
                .debug_selector(|| "project-home-error".into())
                .role(Role::Alert)
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(home_text(error, palette.danger_ink))
                .when(state.connection.revision().is_some(), |row| {
                    row.child(desk::pill(
                        "retry-project-home".into(),
                        "Retry Project home",
                        Tone::Quiet,
                        32.,
                        palette,
                        Rc::new(move || submit(Intent::RefreshProjectHome)),
                    ))
                }),
        )
    })
}

fn home_text(text: &str, ink: u32) -> Div {
    div()
        .min_w_0()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(ink))
        .child(crate::view::safe_text(text))
}

fn titled(project: &ui::ProjectGroup, text: &str) -> String {
    let identifier = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(identifier) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !identifier(c)).unwrap_or(rest.len());
        let token = &rest[..end];
        let title = std::iter::once(&project.master)
            .chain(&project.members)
            .find(|participant| participant.session_id == token && !participant.title.is_empty())
            .map_or(token, |participant| participant.title.as_str());
        out.push_str(title);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn home_section(key: &str, title: &str, palette: ShellPalette) -> Stateful<Div> {
    let id = format!("project-home-{key}");
    div()
        .id(id.clone())
        .scene_probe(&id)
        .debug_selector(move || id)
        .role(Role::Group)
        .aria_label(title.to_owned())
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .pt_3()
        .border_t_1()
        .border_color(rgb(palette.divider))
        .child(
            desk::stat_label(title, palette)
                .id("heading")
                .role(Role::Heading)
                .aria_level(3),
        )
}

#[allow(clippy::too_many_arguments)]
fn entries_section(
    project: &ui::ProjectGroup,
    key: &str,
    title: &str,
    entries: Option<&[ycoding_client::project::Entry]>,
    empty: &str,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let section = home_section(key, title, palette);
    let Some(entries) = entries.filter(|entries| !entries.is_empty()) else {
        return section.child(home_text(empty, palette.secondary_ink));
    };
    section.children(entries.iter().enumerate().map(|(index, entry)| {
        let id = format!("project-{key}-entry-{index}");
        div()
            .id(id.clone())
            .scene_probe(&id)
            .debug_selector(move || id)
            .flex()
            .flex_wrap()
            .items_start()
            .gap_2()
            .py_1()
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        home_text(&titled(project, &entry.text), palette.ink)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when_some(entry.detail.as_deref(), |body, detail| {
                        body.child(home_text(&titled(project, detail), palette.secondary_ink))
                    }),
            )
            .when_some(entry.session_id.as_ref(), |row, session| {
                let action_label = if key == "inbox" {
                    "Open Session to review"
                } else {
                    "Open Session"
                };
                let submit = submit.clone();
                let session = session.clone();
                let label = format!(
                    "{action_label}: {}",
                    crate::view::safe_text(&titled(project, &entry.text))
                );
                row.child(
                    desk::pill(
                        format!("project-{key}-open-{index}"),
                        action_label,
                        Tone::Quiet,
                        30.,
                        palette,
                        Rc::new(move || {
                            if let Some(revision) = revision {
                                submit(Intent::SelectSession {
                                    revision,
                                    session_id: session.clone(),
                                });
                            }
                        }),
                    )
                    .aria_label(label)
                    .when(revision.is_none(), |button| {
                        button
                            .opacity(0.55)
                            .aria_description("Unavailable until the Project is revalidated")
                    }),
                )
            })
    }))
}

#[allow(clippy::too_many_arguments)]
fn project_settings(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    roster: &Entity<bool>,
    settings_state: &Entity<bool>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<Div> {
    let loaded = project_settings_from_workspace(state, &project.id);
    let busy = state.project_busy;
    let editable = revision.filter(|_| !busy);
    let error_state = window.use_keyed_state(
        SharedString::from(format!(
            "project-settings-error-{}-{}",
            project.id, project.revision
        )),
        cx,
        |_, _| Option::<String>::None,
    );
    let error = error_state.read(cx).clone();

    let name_key = format!("project-settings-name-{}-{}", project.id, project.revision);
    let initial_name = project.name.clone();
    let name_buf = window
        .use_keyed_state(SharedString::from(name_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(initial_name))
        })
        .read(cx)
        .clone();

    let settings_signature = format!(
        "{}-{}-{}-{}{}{}",
        u8::from(loaded.loaded),
        loaded
            .concurrency
            .map_or_else(|| "none".to_owned(), |value| value.to_string()),
        u8::from(loaded.has_delegation),
        u8::from(loaded.categories.contains(&DecisionCategory::Permission)),
        u8::from(loaded.categories.contains(&DecisionCategory::Question)),
        u8::from(loaded.categories.contains(&DecisionCategory::Review)),
    );
    let limit_key = format!(
        "project-settings-limit-{}-{}-{settings_signature}",
        project.id, project.revision
    );
    let initial_limit = loaded
        .concurrency
        .map(|value| value.to_string())
        .unwrap_or_default();
    let limit_buf = window
        .use_keyed_state(SharedString::from(limit_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(initial_limit))
        })
        .read(cx)
        .clone();

    let cats_key = format!(
        "project-settings-cats-{}-{}-{settings_signature}",
        project.id, project.revision
    );
    let initial_cats = loaded.categories.clone();
    let cats_state = window.use_keyed_state(SharedString::from(cats_key), cx, |_, _| {
        (
            initial_cats.contains(&DecisionCategory::Permission),
            initial_cats.contains(&DecisionCategory::Question),
            initial_cats.contains(&DecisionCategory::Review),
        )
    });
    let (perm_on, quest_on, review_on) = *cats_state.read(cx);

    let save_name = {
        let submit = submit.clone();
        let project_id = project.id.clone();
        let name_buf = name_buf.clone();
        let error_state = error_state.clone();
        desk::pill_with_context(
            format!("project-settings-save-name-{}", project.id),
            "Save name",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                if let Some(intent) = update_name_intent(editable, &project_id, &name_buf.borrow())
                {
                    error_state.update(cx, |slot, _| *slot = None);
                    submit(intent);
                } else if editable.is_some() {
                    error_state.update(cx, |slot, cx| {
                        *slot = Some("Enter a non-empty project name.".to_owned());
                        cx.notify();
                    });
                }
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    };

    let save_limit = {
        let submit = submit.clone();
        let project_id = project.id.clone();
        let limit_buf = limit_buf.clone();
        let error_state = error_state.clone();
        desk::pill_with_context(
            format!("project-settings-save-limit-{}", project.id),
            "Save concurrency",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                if let Some(intent) = concurrency_intent(editable, &project_id, &limit_buf.borrow())
                {
                    error_state.update(cx, |slot, _| *slot = None);
                    submit(intent);
                } else if editable.is_some() {
                    error_state.update(cx, |slot, cx| {
                        *slot = Some(
                            "Enter a whole number of 1 or more, or leave blank for unlimited."
                                .to_owned(),
                        );
                        cx.notify();
                    });
                }
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    };

    let clear_limit = {
        let submit = submit.clone();
        let project_id = project.id.clone();
        desk::pill(
            format!("project-settings-clear-limit-{}", project.id),
            "No limit",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move || {
                if let Some(intent) = concurrency_intent(editable, &project_id, "") {
                    submit(intent);
                }
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    };

    let can_edit = editable.is_some();
    let category_buttons = [
        ("permission", "Permission", perm_on, 0usize),
        ("question", "Question", quest_on, 1usize),
        ("review", "Review", review_on, 2usize),
    ]
    .into_iter()
    .map(|(slug, label, active, idx)| {
        let cats_state = cats_state.clone();
        desk::pill_with_context(
            format!("project-settings-cat-{slug}-{}", project.id),
            label,
            if active { Tone::Primary } else { Tone::Quiet },
            28.,
            palette,
            Rc::new(move |cx| {
                if !can_edit {
                    return;
                }
                cats_state.update(cx, |flags, cx| {
                    match idx {
                        0 => flags.0 = !flags.0,
                        1 => flags.1 = !flags.1,
                        _ => flags.2 = !flags.2,
                    }
                    cx.notify();
                });
            }),
        )
        .when(!can_edit, |btn| btn.opacity(0.55))
    });

    let save_delegation = {
        let submit = submit.clone();
        let project_id = project.id.clone();
        desk::pill(
            format!("project-settings-save-delegation-{}", project.id),
            "Save delegation",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move || {
                let Some(rev) = editable else {
                    return;
                };
                let mut categories = Vec::new();
                if perm_on {
                    categories.push(DecisionCategory::Permission);
                }
                if quest_on {
                    categories.push(DecisionCategory::Question);
                }
                if review_on {
                    categories.push(DecisionCategory::Review);
                }
                submit(Intent::UpdateProject {
                    revision: rev,
                    project: project_id.clone(),
                    name: None,
                    master_session_id: None,
                    members: None,
                    concurrency: None,
                    delegated_decisions: Some(DelegatedDecisions {
                        categories,
                        actions: None,
                        resources: None,
                        expires_at: None,
                    }),
                });
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    };

    let master_choices = project.members.iter().map(|member| {
        let submit = submit.clone();
        let intent = change_master_intent(editable, project, &member.session_id);
        let title = crate::view::safe_text(&member.title);
        desk::pill(
            format!("project-settings-master-{}", member.session_id),
            &format!("Make master: {title}"),
            Tone::Quiet,
            28.,
            palette,
            Rc::new(move || {
                if let Some(intent) = &intent {
                    submit(intent.clone());
                }
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    });

    let delete = {
        let submit = submit.clone();
        let intent = editable.map(|revision| Intent::DeleteProject {
            revision,
            project: project.id.clone(),
            name: project.name.clone(),
        });
        desk::pill(
            format!("project-settings-delete-{}", project.id),
            "Delete project…",
            Tone::Danger,
            32.,
            palette,
            Rc::new(move || {
                if let Some(intent) = &intent {
                    submit(intent.clone());
                }
            }),
        )
        .when(editable.is_none(), |btn| btn.opacity(0.55))
    };

    let open_members = {
        let roster = roster.clone();
        let settings_state = settings_state.clone();
        desk::pill_with_context(
            format!("project-settings-members-{}", project.id),
            "Project members",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                roster.update(cx, |open, cx| {
                    *open = true;
                    cx.notify();
                });
                settings_state.update(cx, |open, _| *open = false);
            }),
        )
    };
    let done = {
        let roster = roster.clone();
        let settings_state = settings_state.clone();
        desk::pill_with_context(
            format!("project-settings-done-{}", project.id),
            "Done",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                roster.update(cx, |open, _| *open = false);
                settings_state.update(cx, |open, cx| {
                    *open = false;
                    cx.notify();
                });
            }),
        )
    };
    div()
        .id("project-settings-form")
        .role(Role::Group)
        .aria_label("Project settings")
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(desk::stat_label("Name", palette))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_end()
                        .gap_2()
                        .child(super::usage_page::field(
                            name_key,
                            "Project name",
                            280.,
                            name_buf,
                            None,
                            window,
                            cx,
                        ))
                        .child(save_name),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(desk::stat_label("Master", palette))
                .child(master_line(project, palette))
                .when(!project.members.is_empty(), |section| {
                    section.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(master_choices),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(desk::stat_label("Concurrent members", palette))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_end()
                        .gap_2()
                        .child(super::usage_page::field(
                            limit_key,
                            "Members running at once (blank = unlimited)",
                            280.,
                            limit_buf,
                            None,
                            window,
                            cx,
                        ))
                        .child(save_limit)
                        .child(clear_limit),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(desk::stat_label(
                    if loaded.has_delegation {
                        "Delegated decisions (narrowed)"
                    } else {
                        "Delegated decisions (inheriting central policy)"
                    },
                    palette,
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(category_buttons)
                        .child(save_delegation),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(desk::stat_label("Notifications", palette))
                .child(home_text(
                    "Desktop delivers notifications globally under Settings → Notifications. Project-specific delivery scope and recipient filters are not yet supported by the runtime protocol.",
                    palette.secondary_ink,
                )),
        )
        .when_some(error, |form, text| {
            form.child(
                div()
                    .id("project-settings-error")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(text),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(desk::stat_label("Danger zone", palette))
                .child(home_text(
                    "Deleting the Project keeps its Master and member Sessions running with their histories.",
                    palette.secondary_ink,
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .child(delete)
                        .child(div().flex().gap_2().child(open_members).child(done)),
                ),
        )
}

fn is_project_participant(project: &ui::ProjectGroup, session_id: &str) -> bool {
    project.master.session_id == session_id
        || project
            .members
            .iter()
            .any(|member| member.session_id == session_id)
}

fn is_owned_by_any_project(
    state: &ui::State,
    project: &ui::ProjectGroup,
    session_id: &str,
) -> bool {
    if is_project_participant(project, session_id) {
        return true;
    }
    crate::view::displayable_at(&state.projects, &state.connection).is_some_and(|(groups, _)| {
        groups
            .iter()
            .any(|group| is_project_participant(group, session_id))
    })
}

fn eligible_attach_sessions<'a>(
    state: &'a ui::State,
    project: &ui::ProjectGroup,
) -> Vec<&'a ui::SessionRow> {
    let Some((page, _)) = crate::view::displayable_at(&state.sessions, &state.connection) else {
        return Vec::new();
    };
    page.items
        .iter()
        .filter(|row| {
            !row.archived
                && row.ordinary
                && row.parent_id.is_none()
                && !is_owned_by_any_project(state, project, &row.id)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn project_sessions(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    roster_state: &Entity<bool>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let busy = state.project_busy;
    let project_id = project.id.clone();
    let delete = {
        let submit = submit.clone();
        let intent = revision
            .filter(|_| !busy)
            .map(|revision| Intent::DeleteProject {
                revision,
                project: project.id.clone(),
                name: project.name.clone(),
            });
        desk::pill(
            format!("project-delete-{}", project.id),
            "Delete…",
            Tone::Danger,
            32.,
            palette,
            Rc::new(move || {
                if let Some(intent) = &intent {
                    submit(intent.clone());
                }
            }),
        )
        .when(revision.is_none() || busy, |button| button.opacity(0.55))
    };
    let roster = std::iter::once((true, &project.master))
        .chain(project.members.iter().map(|member| (false, member)))
        .map(|(master, participant)| {
            let role = if master {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.current_ink))
                    .child(div().text_size(px(9.)).child("◆"))
                    .child("master")
            } else {
                desk::status_label(
                    &crate::view::safe_text(&participant.state),
                    participant_status(&participant.state),
                    palette,
                )
            };
            let id = format!("project-roster-{}", participant.session_id);
            div()
                .id(id.clone())
                .debug_selector(move || id)
                .role(Role::Row)
                .flex()
                .items_center()
                .gap_4()
                .min_h(px(48.))
                .px_4()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(div().w(px(112.)).flex_none().child(role))
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(280.))
                        .flex_shrink(1.)
                        .truncate()
                        .text_size(px(14.))
                        .text_color(rgb(palette.ink))
                        .child(crate::view::safe_text(&participant.title)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(crate::view::safe_text(&participant.directory)),
                )
                .when(master, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(crate::presentation::tokens::LABEL.size))
                            .text_color(rgb(palette.secondary_ink))
                            .child(crate::view::safe_text(&participant.state)),
                    )
                })
                .when(!master, |row| {
                    let detach_send = submit.clone();
                    let detach_project = project_id.clone();
                    let detach_session = participant.session_id.clone();
                    let detach_label = format!(
                        "Detach {} from project",
                        crate::view::safe_text(&participant.title)
                    );
                    let detach_revision = revision.filter(|_| !busy);
                    row.child(
                        desk::pill(
                            format!("project-detach-{detach_session}"),
                            "Detach",
                            Tone::Quiet,
                            28.,
                            palette,
                            Rc::new(move || {
                                if let Some(revision) = detach_revision {
                                    detach_send(Intent::ChangeMember {
                                        revision,
                                        change: ui::MemberChange::Detach {
                                            project: detach_project.clone(),
                                            session_id: detach_session.clone(),
                                        },
                                    });
                                }
                            }),
                        )
                        .aria_label(detach_label)
                        .when(detach_revision.is_none(), |button| button.opacity(0.55)),
                    )
                })
                .child({
                    let session_id = participant.session_id.clone();
                    let send = submit.clone();
                    let label = format!(
                        "Open Session: {}",
                        crate::view::safe_text(&participant.title)
                    );
                    desk::pill(
                        format!("project-open-{session_id}"),
                        "Open",
                        Tone::Quiet,
                        28.,
                        palette,
                        Rc::new(move || {
                            if let Some(revision) = revision {
                                send(Intent::SelectSession {
                                    revision,
                                    session_id: session_id.clone(),
                                });
                            }
                        }),
                    )
                    .aria_label(label)
                    .when(revision.is_none(), |button| button.opacity(0.55))
                })
        });
    let attach_key = format!("project-attach-{}", project.id);
    let attach_text = window
        .use_keyed_state(SharedString::from(attach_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let new_dir_key = format!("project-new-dir-{}", project.id);
    let new_dir_text = window
        .use_keyed_state(SharedString::from(new_dir_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let new_title_key = format!("project-new-title-{}", project.id);
    let new_title_text = window
        .use_keyed_state(SharedString::from(new_title_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let member_error_state = window.use_keyed_state(
        SharedString::from(format!("project-member-error-{}", project.id)),
        cx,
        |_, _| Option::<String>::None,
    );
    let member_error = member_error_state.read(cx).clone();
    let eligible = eligible_attach_sessions(state, project);
    let available_picker = revision
        .filter(|_| !busy && !eligible.is_empty())
        .map(|rev| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(desk::stat_label("Available Sessions to attach", palette))
                .children(eligible.into_iter().take(6).map(|row| {
                    let send = submit.clone();
                    let proj = project.id.clone();
                    let sid = row.id.clone();
                    let title = if row.title.trim().is_empty() {
                        row.id.clone()
                    } else {
                        crate::view::safe_text(&row.title)
                    };
                    let dir = row
                        .directory
                        .as_deref()
                        .map(crate::view::safe_text)
                        .unwrap_or_default();
                    div()
                        .id(format!("project-candidate-{}", row.id))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .py_1()
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(home_text(&title, palette.ink))
                                .when(!dir.is_empty(), |col| {
                                    col.child(home_text(&dir, palette.secondary_ink))
                                }),
                        )
                        .child(desk::pill(
                            format!("project-candidate-attach-{}", row.id),
                            "Attach",
                            Tone::Quiet,
                            28.,
                            palette,
                            Rc::new(move || {
                                send(Intent::ChangeMember {
                                    revision: rev,
                                    change: ui::MemberChange::Attach {
                                        project: proj.clone(),
                                        session_id: sid.clone(),
                                    },
                                });
                            }),
                        ))
                }))
        });
    let member_change = revision.filter(|_| !busy);
    let member_controls = Some({
        let attach_send = submit.clone();
        let attach_project = project.id.clone();
        let attach_buf = attach_text.clone();
        let attach_err = member_error_state.clone();
        let attach_id = format!("project-attach-submit-{}", project.id);
        let attach_btn = match member_change {
            Some(revision) => desk::pill_with_context(
                attach_id,
                "Attach session",
                Tone::Quiet,
                32.,
                palette,
                Rc::new(move |cx| {
                    let session_id = attach_buf.borrow().trim().to_owned();
                    if session_id.is_empty() {
                        attach_err.update(cx, |slot, cx| {
                            *slot = Some("Enter a Session ID to attach.".to_owned());
                            cx.notify();
                        });
                        return;
                    }
                    attach_err.update(cx, |slot, _| *slot = None);
                    attach_send(Intent::ChangeMember {
                        revision,
                        change: ui::MemberChange::Attach {
                            project: attach_project.clone(),
                            session_id,
                        },
                    });
                }),
            ),
            None => crate::gpui_view::disabled_button(
                attach_id,
                "Attach session",
                "Attach session".into(),
            )
            .opacity(0.55),
        };
        let new_send = submit.clone();
        let new_project = project.id.clone();
        let new_project_revision = project.revision;
        let new_dir_buf = new_dir_text.clone();
        let new_title_buf = new_title_text.clone();
        let new_err = member_error_state.clone();
        let new_id = format!("project-new-member-submit-{}", project.id);
        let new_btn = match member_change {
            Some(revision) => desk::pill_with_context(
                new_id,
                "New member",
                Tone::Primary,
                32.,
                palette,
                Rc::new(move |cx| {
                    let directory = new_dir_buf.borrow().trim().to_owned();
                    if directory.is_empty() {
                        new_err.update(cx, |slot, cx| {
                            *slot =
                                Some("Enter a directory for the new member Session.".to_owned());
                            cx.notify();
                        });
                        return;
                    }
                    new_err.update(cx, |slot, _| *slot = None);
                    let title = new_title_buf.borrow().trim().to_owned();
                    new_send(Intent::ChangeMember {
                        revision,
                        change: ui::MemberChange::New {
                            project: new_project.clone(),
                            project_revision: new_project_revision,
                            directory,
                            title: (!title.is_empty()).then_some(title),
                        },
                    });
                }),
            ),
            None => crate::gpui_view::disabled_button(new_id, "New member", "New member".into())
                .opacity(0.55),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .child(super::usage_page::field(
                        attach_key,
                        "Attach existing Session ID",
                        280.,
                        attach_text,
                        None,
                        window,
                        cx,
                    ))
                    .child(attach_btn),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .child(super::usage_page::field(
                        new_dir_key,
                        "New member directory",
                        280.,
                        new_dir_text,
                        None,
                        window,
                        cx,
                    ))
                    .child(super::usage_page::field(
                        new_title_key,
                        "Title (optional)",
                        200.,
                        new_title_text,
                        None,
                        window,
                        cx,
                    ))
                    .child(new_btn),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_wrap()
                .justify_between()
                .gap_2()
                .child(desk::stat_label(
                    "Roster · Master & member Sessions",
                    palette,
                ))
                .child(desk::stat_label(&tally(project), palette)),
        )
        .child(
            div()
                .id("project-roster")
                .role(Role::Table)
                .aria_label("Roster")
                .flex()
                .flex_col()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .children(roster),
        )
        .children(available_picker)
        .when_some(member_error, |col, text| {
            col.child(
                div()
                    .id("project-member-error")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(text),
            )
        })
        .children(member_controls)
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
                        .items_center()
                        .gap_2()
                        .child(desk::stat_label("Danger zone", palette))
                        .child(delete),
                )
                .child({
                    let roster_state = roster_state.clone();
                    desk::pill_with_context(
                        format!("project-members-home-{}", project.id),
                        "Project Home",
                        Tone::Quiet,
                        32.,
                        palette,
                        Rc::new(move |cx| {
                            roster_state.update(cx, |open, cx| {
                                *open = false;
                                cx.notify();
                            });
                        }),
                    )
                }),
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SwarmLane {
    Planned,
    Working,
    NeedsInput,
    Finished,
}

impl SwarmLane {
    const ALL: [Self; 4] = [
        Self::Planned,
        Self::Working,
        Self::NeedsInput,
        Self::Finished,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Working => "working",
            Self::NeedsInput => "blocked",
            Self::Finished => "finished",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Planned => "Planned",
            Self::Working => "Working",
            Self::NeedsInput => "Needs input",
            Self::Finished => "Finished",
        }
    }
}

fn swarm_lane_for_state(state: &str) -> SwarmLane {
    match state.trim().to_ascii_lowercase().as_str() {
        "completed" | "done" | "verified" | "cancelled" => SwarmLane::Finished,
        "waiting" | "blocked" | "failed" | "lost" | "needs_input" | "needs-input" => {
            SwarmLane::NeedsInput
        }
        "running" | "starting" | "supervising" | "working" | "active" | "cancelling" => {
            SwarmLane::Working
        }
        _ => SwarmLane::Planned,
    }
}

fn participant_title(project: &ui::ProjectGroup, session_id: &str) -> String {
    std::iter::once(&project.master)
        .chain(&project.members)
        .find(|p| p.session_id == session_id && !p.title.trim().is_empty())
        .map(|p| crate::view::safe_text(&p.title))
        .unwrap_or_else(|| crate::view::safe_text(session_id))
}

fn board_rows(
    board: &ui::ProjectBoard,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let open_session = |id: String, label: &str, session_id: &str| {
        let rev = revision?;
        if !is_project_participant(project, session_id) {
            return None;
        }
        let send = submit.clone();
        let session_id = session_id.to_owned();
        let name = format!("{label} {}", participant_title(project, &session_id));
        Some(
            desk::pill(
                id,
                label,
                Tone::Quiet,
                26.,
                palette,
                Rc::new(move || {
                    send(Intent::SelectSession {
                        revision: rev,
                        session_id: session_id.clone(),
                    })
                }),
            )
            .aria_label(name),
        )
    };
    let mut content = div().flex().flex_col().gap_4();

    let mut lanes_row = div().flex().flex_wrap().items_start().gap_3();
    for lane in SwarmLane::ALL {
        let lane_tasks: Vec<_> = board
            .tasks
            .iter()
            .filter(|task| swarm_lane_for_state(&task.state) == lane)
            .collect();
        let expanded = window.use_keyed_state(
            SharedString::from(format!("swarm-lane-{}-{}", project.id, lane.key())),
            cx,
            |_, _| true,
        );
        let open = *expanded.read(cx);
        let title = format!("{} · {}", lane.label(), lane_tasks.len());
        let header = super::action_button_with_context(
            format!("swarm-lane-toggle-{}-{}", project.id, lane.key()),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(desk::glyph(
                    if open {
                        desk::Glyph::ChevronDown
                    } else {
                        desk::Glyph::ChevronRight
                    },
                    palette.current_ink,
                ))
                .child(desk::stat_label(&title, palette)),
            title,
            None,
            Rc::new(move |cx| {
                expanded.update(cx, |value, cx| {
                    *value = !*value;
                    cx.notify();
                });
            }),
        )
        .aria_expanded(open)
        .hover(move |style| crate::gpui_host::shell::raise(style, palette));
        let mut col = div()
            .id(format!("swarm-lane-{}", lane.key()))
            .role(Role::Group)
            .aria_label(lane.label().to_owned())
            .flex_1()
            .min_w(px(192.))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .child(header);
        if open {
            if lane_tasks.is_empty() {
                col = col.child(home_text("No tasks in this lane.", palette.secondary_ink));
            } else {
                for (index, task) in lane_tasks.iter().enumerate() {
                    let owner_label = if task.owner_id.is_empty() {
                        "Unassigned".to_owned()
                    } else {
                        participant_title(project, &task.owner_id)
                    };
                    let open_owner = open_session(
                        format!("swarm-task-open-{}", task.id),
                        "Open owner",
                        &task.owner_id,
                    );
                    let open_task = open_session(
                        format!("swarm-task-session-{}", task.id),
                        "Open session",
                        &task.session_id,
                    );
                    col = col.child(
                        div()
                            .id(format!("swarm-task-{}", task.id))
                            .debug_selector(move || format!("swarm-task-{}-{index}", lane.key()))
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .bg(rgb(palette.sheet))
                            .child(
                                home_text(&task.title, palette.ink)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(home_text(
                                &format!("{} · Owner {owner_label}", task.state),
                                palette.secondary_ink,
                            ))
                            .when(!task.dependencies.is_empty(), |card| {
                                let deps = task.dependencies.join(", ");
                                card.child(home_text(
                                    &format!("Depends on: {deps}"),
                                    palette.secondary_ink,
                                ))
                            })
                            .when_some(task.summary.as_deref(), |card, summary| {
                                card.child(home_text(summary, palette.secondary_ink))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .pt_1()
                                    .children(open_owner)
                                    .children(open_task),
                            ),
                    );
                }
            }
        }
        lanes_row = lanes_row.child(col);
    }
    content = content.child(lanes_row);

    for (label, rows) in [
        ("Owners", &board.nodes),
        ("Handoffs", &board.handoffs),
        ("Reviews", &board.reviews),
    ] {
        let expanded = window.use_keyed_state(
            SharedString::from(format!("board-{}-{label}", project.id)),
            cx,
            |_, _| true,
        );
        let open = *expanded.read(cx);
        let title = format!("{label} ({})", rows.len());
        let header = super::action_button_with_context(
            format!("project-section-{label}"),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(desk::glyph(
                    if open {
                        desk::Glyph::ChevronDown
                    } else {
                        desk::Glyph::ChevronRight
                    },
                    palette.current_ink,
                ))
                .child(desk::stat_label(&title, palette)),
            title,
            None,
            Rc::new(move |cx| {
                expanded.update(cx, |value, cx| {
                    *value = !*value;
                    cx.notify();
                })
            }),
        )
        .aria_expanded(open)
        .hover(move |style| crate::gpui_host::shell::raise(style, palette));
        let mut section = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_3()
            .border_t_1()
            .border_color(rgb(palette.divider))
            .child(header);
        for (index, row) in rows.iter().enumerate().filter(|_| open) {
            let mut display = if label == "Owners" {
                crate::view::safe_text(&row.text)
            } else {
                titled(project, &row.text)
            };
            if let Some(parent) = &row.parent_id {
                display.push_str(&format!(" · Parent {}", participant_title(project, parent)));
            }
            let open_session = open_session(
                format!("project-{label}-open-{index}"),
                "Open session",
                &row.session_id,
            );
            section = section.child(
                div()
                    .id(format!("project-{label}-{index}"))
                    .debug_selector(move || format!("project-{label}-{index}"))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_l_1()
                    .border_color(rgb(palette.divider))
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .text_color(rgb(palette.ink))
                    .child(div().flex_1().min_w_0().child(display))
                    .children(open_session),
            );
        }
        content = content.child(section);
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;

    fn participant(session_id: &str, title: &str) -> ui::Participant {
        ui::Participant {
            session_id: session_id.into(),
            title: title.into(),
            directory: "/synthetic/release".into(),
            state: "idle".into(),
        }
    }

    #[test]
    fn project_home_names_participants_by_title_instead_of_session_identifier() {
        let project = ui::ProjectGroup {
            id: "cgrp_release".into(),
            name: "Release train".into(),
            outcome: None,
            revision: 3,
            active: true,
            master: participant("ses_lead", "Coordinate the release"),
            members: vec![
                participant("ses_relay", "Relay reconnect"),
                participant("ses_untitled", ""),
            ],
        };
        assert_eq!(
            titled(&project, "ses_relay · waiting · pending · uncertain"),
            "Relay reconnect · waiting · pending · uncertain"
        );
        assert_eq!(
            titled(
                &project,
                "Waiting for a target. · Task msg_reconnect · Owner ses_lead"
            ),
            "Waiting for a target. · Task msg_reconnect · Owner Coordinate the release"
        );
        assert_eq!(
            titled(&project, "From ses_check · ses_relay_2 · ses_untitled"),
            "From ses_check · ses_relay_2 · ses_untitled",
            "unknown, longer or untitled identifiers stay as reported"
        );
    }

    #[test]
    fn create_intent_needs_a_revision_a_name_and_a_directory() {
        assert_eq!(
            create_intent(
                Some(5),
                "  Release train ",
                " /synthetic/release ",
                "",
                None
            ),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release train".into(),
                directory: "/synthetic/release".into(),
                outcome: None,
                master_session_id: None,
            })
        );
        assert!(create_intent(None, "Build", "/synthetic", "", None).is_err());
        assert!(create_intent(Some(5), "  ", "/synthetic", "", None).is_err());
        assert!(create_intent(Some(5), "Build", "", "", None).is_err());
    }

    #[test]
    fn choosing_an_existing_master_sends_it_and_needs_no_directory() {
        assert_eq!(
            create_intent(Some(5), "Release", "", "", Some("ses_plan")),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release".into(),
                directory: String::new(),
                outcome: None,
                master_session_id: Some("ses_plan".into()),
            })
        );
    }

    #[test]
    fn create_intent_validates_optional_utf16_outcome() {
        assert_eq!(
            create_intent(Some(5), "Release", "/synthetic/release", "   \n ", None),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release".into(),
                directory: "/synthetic/release".into(),
                outcome: None,
                master_session_id: None,
            })
        );
        assert_eq!(
            create_intent(Some(5), "Release", "/synthetic/release", " \u{feff} ", None),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release".into(),
                directory: "/synthetic/release".into(),
                outcome: None,
                master_session_id: None,
            })
        );
        assert_eq!(
            create_intent(Some(5), "Release", "/synthetic/release", "\u{0085}", None),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release".into(),
                directory: "/synthetic/release".into(),
                outcome: Some("\u{0085}".into()),
                master_session_id: None,
            })
        );
        let exact_utf16 = "😀".repeat(1000);
        assert_eq!(exact_utf16.encode_utf16().count(), 2000);
        assert_eq!(
            create_intent(Some(5), "Release", "/synthetic/release", &exact_utf16, None),
            Ok(Intent::CreateProject {
                revision: 5,
                name: "Release".into(),
                directory: "/synthetic/release".into(),
                outcome: Some(exact_utf16.clone()),
                master_session_id: None,
            })
        );
        let over_utf16 = format!("{exact_utf16}a");
        assert_eq!(over_utf16.chars().count(), 1001);
        assert_eq!(over_utf16.encode_utf16().count(), 2001);
        assert!(
            create_intent(Some(5), "Release", "/synthetic/release", &over_utf16, None).is_err()
        );
        assert!(
            create_intent(
                Some(5),
                "Release",
                "/synthetic/release",
                &format!(" {}", "a".repeat(2000)),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn update_name_and_concurrency_intents_validate_inputs() {
        assert_eq!(
            update_name_intent(Some(7), "cgrp_1", "  New Name  "),
            Some(Intent::UpdateProject {
                revision: 7,
                project: "cgrp_1".into(),
                name: Some("New Name".into()),
                master_session_id: None,
                members: None,
                concurrency: None,
                delegated_decisions: None,
            })
        );
        assert_eq!(update_name_intent(Some(7), "cgrp_1", "   "), None);
        assert_eq!(update_name_intent(None, "cgrp_1", "Valid"), None);

        assert_eq!(
            concurrency_intent(Some(7), "cgrp_1", ""),
            Some(Intent::UpdateProject {
                revision: 7,
                project: "cgrp_1".into(),
                name: None,
                master_session_id: None,
                members: None,
                concurrency: Some(Concurrency::Unlimited),
                delegated_decisions: None,
            })
        );
        assert_eq!(
            concurrency_intent(Some(7), "cgrp_1", "4"),
            Some(Intent::UpdateProject {
                revision: 7,
                project: "cgrp_1".into(),
                name: None,
                master_session_id: None,
                members: None,
                concurrency: Some(Concurrency::Limit(4)),
                delegated_decisions: None,
            })
        );
        assert_eq!(concurrency_intent(Some(7), "cgrp_1", "0"), None);
        assert_eq!(concurrency_intent(Some(7), "cgrp_1", "abc"), None);
    }

    #[test]
    fn change_master_intent_keeps_previous_master_as_member() {
        let project = ui::ProjectGroup {
            id: "cgrp_1".into(),
            name: "Core".into(),
            outcome: None,
            revision: 2,
            active: true,
            master: participant("ses_m", "Master"),
            members: vec![
                participant("ses_a", "Member A"),
                participant("ses_b", "Member B"),
            ],
        };
        assert_eq!(
            change_master_intent(Some(9), &project, "ses_a"),
            Some(Intent::UpdateProject {
                revision: 9,
                project: "cgrp_1".into(),
                name: None,
                master_session_id: Some("ses_a".into()),
                members: Some(vec!["ses_m".into(), "ses_b".into()]),
                concurrency: None,
                delegated_decisions: None,
            })
        );
        assert_eq!(change_master_intent(Some(9), &project, "ses_m"), None);
        assert_eq!(change_master_intent(Some(9), &project, "ses_unknown"), None);
    }

    #[test]
    fn project_screen_for_id_distinguishes_overview_creation_and_details() {
        assert_eq!(
            project_screen_for_id(82),
            Some(ProjectScreenTarget::NewProject)
        );
        assert_eq!(project_screen_for_id(83), Some(ProjectScreenTarget::Home));
        assert_eq!(
            project_screen_for_id(84),
            Some(ProjectScreenTarget::Members)
        );
        assert_eq!(
            project_screen_for_id(85),
            Some(ProjectScreenTarget::Settings)
        );
        assert_eq!(
            project_screen_for_id(86),
            Some(ProjectScreenTarget::SwarmBoard)
        );
        assert_eq!(
            project_screen_for_id(7),
            Some(ProjectScreenTarget::Overview)
        );
        assert_eq!(
            resolve_active_target(Some(ProjectScreenTarget::Members), project_screen_for_id(7)),
            None
        );
        assert_eq!(project_screen_for_id(81), None);
        assert_eq!(project_screen_for_id(87), None);
    }

    #[test]
    fn swarm_lane_matches_reported_task_state() {
        assert_eq!(swarm_lane_for_state("pending"), SwarmLane::Planned);
        assert_eq!(swarm_lane_for_state("running"), SwarmLane::Working);
        assert_eq!(swarm_lane_for_state("blocked"), SwarmLane::NeedsInput);
        assert_eq!(swarm_lane_for_state("waiting"), SwarmLane::NeedsInput);
        assert_eq!(swarm_lane_for_state("completed"), SwarmLane::Finished);
    }

    #[test]
    fn eligible_attach_sessions_excludes_members_archived_and_subagents() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "0.4.0".into(),
            pid: 1,
        };
        let row =
            |id: &str, archived: bool, ordinary: bool, parent_id: Option<&str>| ui::SessionRow {
                id: id.into(),
                title: id.into(),
                directory: Some("/repo".into()),
                parent_id: parent_id.map(str::to_owned),
                origin: None,
                activity: 1,
                archived,
                removed: false,
                pinned: false,
                ordinary,
                status_known: true,
                running: false,
                waiting: false,
            };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 3,
            value: ui::SessionPage {
                items: vec![
                    row("ses_master", false, true, None),
                    row("ses_member", false, true, None),
                    row("ses_archived", true, true, None),
                    row("ses_special", false, false, None),
                    row("ses_child", false, true, Some("ses_master")),
                    row("ses_free", false, true, None),
                ],
                next: None,
            },
        });
        let project = ui::ProjectGroup {
            id: "cgrp_1".into(),
            name: "Core".into(),
            outcome: None,
            revision: 1,
            active: true,
            master: participant("ses_master", "Master"),
            members: vec![participant("ses_member", "Member")],
        };
        let eligible: Vec<&str> = eligible_attach_sessions(&state, &project)
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(eligible, vec!["ses_free"]);
    }

    #[test]
    fn page_copy_distinguishes_projects_and_82_through_86() {
        let views = [
            (None, "Projects"),
            (Some(ProjectScreenTarget::NewProject), "New project"),
            (Some(ProjectScreenTarget::Home), "Project Home"),
            (Some(ProjectScreenTarget::Members), "Project members"),
            (Some(ProjectScreenTarget::Settings), "Project settings"),
            (Some(ProjectScreenTarget::SwarmBoard), "Swarm board"),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (target, expected_title) in views {
            let copy = page_copy(target);
            assert_eq!(copy.title, expected_title);
            assert!(
                seen.insert(copy.title),
                "duplicate page heading for {target:?}: {}",
                copy.title
            );
            assert!(!copy.eyebrow.is_empty());
            assert!(!copy.empty_title.is_empty());
            assert!(!copy.empty_body.is_empty());
        }
    }

    #[test]
    fn active_target_persists_83_through_86_until_cleared_or_switched() {
        assert_eq!(
            resolve_active_target(None, Some(ProjectScreenTarget::Members)),
            Some(ProjectScreenTarget::Members)
        );
        assert_eq!(
            resolve_active_target(Some(ProjectScreenTarget::Members), None),
            Some(ProjectScreenTarget::Members)
        );
        assert_eq!(
            resolve_active_target(
                Some(ProjectScreenTarget::Members),
                Some(ProjectScreenTarget::Settings)
            ),
            Some(ProjectScreenTarget::Settings)
        );
        assert_eq!(
            resolve_active_target(
                Some(ProjectScreenTarget::Settings),
                Some(ProjectScreenTarget::NewProject)
            ),
            None
        );
    }

    #[gpui::test]
    fn empty_project_views_83_through_86_expose_distinct_headings_and_back_action(
        cx: &mut gpui::TestAppContext,
    ) {
        for (jump, expected_label, expected_group) in [
            (ProjectScreenTarget::Home, "Project Home", "No project yet"),
            (
                ProjectScreenTarget::Members,
                "Project members",
                "No project yet",
            ),
            (
                ProjectScreenTarget::Settings,
                "Project settings",
                "No project yet",
            ),
            (
                ProjectScreenTarget::SwarmBoard,
                "Swarm board",
                "No project yet",
            ),
        ] {
            struct View {
                jump: Option<ProjectScreenTarget>,
                state: ui::State,
            }
            impl Render for View {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    Page {
                        jump: self.jump.take(),
                        state: self.state.clone(),
                        submit: Rc::new(|_| {}),
                        palette: crate::presentation::shell_palette("dark", true),
                    }
                }
            }
            let mut state = ui::State::default();
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 1,
                version: "0.4.0".into(),
                pid: 1,
            };
            state.projects = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Vec::new(),
            });
            let (_window, cx) = cx.add_window_view(move |_, _| View {
                jump: Some(jump),
                state: state.clone(),
            });
            cx.run_until_parked();
            let heading = cx.debug_bounds("projects-page-heading");
            assert!(
                heading.is_some(),
                "expected projects-page-heading for {expected_label}"
            );
            assert!(
                cx.debug_bounds("projects-empty-state").is_some(),
                "expected projects-empty-state ({expected_group}) for {expected_label}"
            );
            assert!(
                cx.debug_bounds("projects-empty-back").is_some(),
                "expected Back to Projects action on empty {expected_label}"
            );
        }
    }
}

#[cfg(test)]
mod controls_tests;
