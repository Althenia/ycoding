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
            eyebrow: "Coordination · New project",
            title: "New project",
            empty_title: "No projects",
            empty_body: "Name a project and choose a directory for its master Session.",
        },
        Some(ProjectScreenTarget::Home) => PageCopy {
            eyebrow: "Coordination · Project Home",
            title: "Project Home",
            empty_title: "No project yet",
            empty_body: "Create a project to inspect its outcome, next step, priorities, inbox, and recorded decisions.",
        },
        Some(ProjectScreenTarget::Members) => PageCopy {
            eyebrow: "Coordination · Project members",
            title: "Project members",
            empty_title: "No project yet",
            empty_body: "Create a project to attach existing Sessions, start new members, or manage the Master.",
        },
        Some(ProjectScreenTarget::Settings) => PageCopy {
            eyebrow: "Coordination · Project settings",
            title: "Project settings",
            empty_title: "No project yet",
            empty_body: "Create a project to configure concurrency, delegation rules, and notification recipients.",
        },
        Some(ProjectScreenTarget::SwarmBoard) => PageCopy {
            eyebrow: "Coordination · Swarm board",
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
        if let Some(target) = jump {
            let want_create = target == ProjectScreenTarget::NewProject;
            creating.update(cx, |open, _| {
                *open = want_create;
            });
            let next_target = resolve_active_target(*active_target.read(cx), Some(target));
            active_target.update(cx, |slot, _| {
                *slot = next_target;
            });
        }
        let open = *creating.read(cx);
        let current_target = *active_target.read(cx);
        let effective_target = if open {
            Some(ProjectScreenTarget::NewProject)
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
                            board.target.revision == rev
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
        let copy = page_copy(effective_target);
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
        let head = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .flex_none()
            .pb_4()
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
                    .child(refresh)
                    .child(new_project),
            );
        let form = open.then(|| {
            if ready {
                create_form(&state, &submit, &creating, palette, window, cx).into_any_element()
            } else {
                disconnected_create_card(&creating, palette).into_any_element()
            }
        });
        let body = match crate::view::displayable_at(&state.projects, &state.connection) {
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
                register(
                    &state,
                    projects,
                    revision,
                    jump_for_detail,
                    &submit,
                    palette,
                    window,
                    cx,
                )
                .into_any_element()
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
            .gap_4()
            .pt_6()
            .pb_4()
            .child(head)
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
                .max_w(px(560.))
                .text_size(px(14.))
                .line_height(px(22.))
                .text_color(rgb(palette.secondary_ink))
                .child(copy.empty_body.to_owned()),
        )
        .children(back)
        .into_any_element()
}

fn create_intent(revision: Option<u64>, name: &str, directory: &str) -> Option<Intent> {
    let (name, directory) = (name.trim(), directory.trim());
    (!name.is_empty() && !directory.is_empty()).then_some(Intent::CreateProject {
        revision: revision?,
        name: name.to_owned(),
        directory: directory.to_owned(),
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct LoadedProjectSettings {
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

fn create_form(
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
    creating: &Entity<bool>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let key = format!("projects-create-{}", state.connection.generation);
    let texts = window.use_keyed_state(SharedString::from(key.clone()), cx, |_, _| {
        [(); 2].map(|()| Rc::new(RefCell::new(String::new())))
    });
    let texts = texts.read(cx).clone();
    let error_state =
        window.use_keyed_state(SharedString::from(format!("{key}-error")), cx, |_, _| {
            Option::<String>::None
        });
    let error = error_state.read(cx).clone();
    let mut fields = div().flex().flex_wrap().items_end().gap_3();
    for (index, (slug, label)) in [("name", "Project name"), ("directory", "Directory")]
        .into_iter()
        .enumerate()
    {
        fields = fields.child(
            div()
                .id(format!("projects-create-{slug}"))
                .debug_selector(move || format!("projects-create-{slug}"))
                .child(super::usage_page::field(
                    format!("{key}-{slug}"),
                    label,
                    if index == 0 { 240. } else { 360. },
                    texts[index].clone(),
                    None,
                    window,
                    cx,
                )),
        );
    }
    let revision = state.connection.revision();
    let create = {
        let submit = submit.clone();
        let creating = creating.clone();
        let texts = texts.clone();
        let error_state = error_state.clone();
        desk::pill_with_context(
            "projects-create".into(),
            "Create project",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                let [name, directory] = texts.each_ref().map(|text| text.borrow().clone());
                let Some(intent) = create_intent(revision, &name, &directory) else {
                    let msg = if revision.is_none() {
                        "Connect to a machine before creating a Project."
                    } else if name.trim().is_empty() {
                        "Enter a project name."
                    } else {
                        "Enter a directory for the master Session."
                    };
                    error_state.update(cx, |slot, cx| {
                        *slot = Some(msg.to_owned());
                        cx.notify();
                    });
                    return;
                };
                error_state.update(cx, |slot, _| *slot = None);
                submit(intent);
                creating.update(cx, |open, cx| {
                    *open = false;
                    cx.notify();
                });
            }),
        )
    };
    let cancel = {
        let creating = creating.clone();
        let error_state = error_state.clone();
        desk::pill_with_context(
            "projects-create-cancel".into(),
            "Cancel",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                error_state.update(cx, |slot, _| *slot = None);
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
                .child(
                    "Name it, then choose the directory for its master Session. Outcome and priorities are tracked in Project Home once created.",
                ),
        )
        .child(fields)
        .when_some(error, |card, text| {
            card.child(
                div()
                    .id("projects-create-error")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(text),
            )
        })
        .child(div().flex().gap_2().child(create).child(cancel))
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
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let list = desk::MasterList::with_initial(
        "projects",
        projects.iter().map(|project| project.id.clone()).collect(),
        crate::project_home::selected_group(state, projects).map(|group| group.id.clone()),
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
    let rows = projects.iter().enumerate().map(|(index, project)| {
        let selected = index == list.selected;
        let name = crate::view::safe_text(&project.name);
        let sessions = 1 + project.members.len();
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
                .child(match sessions {
                    1 => "1 Session".to_owned(),
                    count => format!("{count} Sessions"),
                }),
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
    let list_column = div()
        .id("projects-register")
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
                    &format!("Register ({})", projects.len()),
                    palette,
                ))
                .child(desk::stat_label(
                    &format!(
                        "{} active",
                        projects.iter().filter(|project| project.active).count()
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
        );
    let detail = projects
        .get(list.selected)
        .map(|project| detail(state, project, revision, jump, submit, palette, window, cx));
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
            .filter(|board| &board.target == target)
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
    let board_control = {
        let submit = submit.clone();
        let target = target.clone();
        disclosure(
            format!("project-board-{}", project.id),
            "Swarm board",
            board.is_some(),
            target.is_some(),
            palette,
            Rc::new(move |_| {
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
        roster_open && !settings_open && can_toggle_roster,
        can_toggle_roster,
        palette,
        {
            let settings_state = settings_state.clone();
            let roster = roster.clone();
            Rc::new(move |cx| {
                if can_toggle_roster {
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
        settings_open && can_toggle_roster,
        can_toggle_roster,
        palette,
        {
            let roster = roster.clone();
            let settings_state = settings_state.clone();
            Rc::new(move |cx| {
                if can_toggle_roster {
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
                .py_3()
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
                        .child(project_status(project, palette)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(roster_control)
                        .child(settings_control)
                        .child(board_control),
                ),
        )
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
        "Open Project conversation",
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
    let outcome = home_section("outcome", "Outcome", palette)
        .min_h(px(if short { 72. } else { 140. }))
        .justify_center()
        .px_6()
        .py(px(if short { 6. } else { 20. }))
        .border_1()
        .border_color(rgb(palette.divider))
        .rounded(px(12.))
        .bg(rgb(palette.recess))
        .child(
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
            "project-settings-error-{}-{}-{}",
            state.connection.generation, project.id, project.revision
        )),
        cx,
        |_, _| Option::<String>::None,
    );
    let error = error_state.read(cx).clone();

    let name_key = format!(
        "project-settings-name-{}-{}-{}",
        state.connection.generation, project.id, project.revision
    );
    let initial_name = project.name.clone();
    let name_buf = window
        .use_keyed_state(SharedString::from(name_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(initial_name))
        })
        .read(cx)
        .clone();

    let limit_key = format!(
        "project-settings-limit-{}-{}-{}",
        state.connection.generation, project.id, project.revision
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
        "project-settings-cats-{}-{}-{}",
        state.connection.generation, project.id, project.revision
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
                .child(desk::stat_label("Concurrency limit", palette))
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
                && row.id != project.master.session_id
                && !project
                    .members
                    .iter()
                    .any(|member| member.session_id == row.id)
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
                .when_some(revision, |row, revision| {
                    let session_id = participant.session_id.clone();
                    let send = submit.clone();
                    let label = format!(
                        "Open Session: {}",
                        crate::view::safe_text(&participant.title)
                    );
                    let row = row.when(!master && !busy, |row| {
                        let detach_send = submit.clone();
                        let detach_project = project_id.clone();
                        let detach_session = session_id.clone();
                        let detach_label = format!(
                            "Detach {} from project",
                            crate::view::safe_text(&participant.title)
                        );
                        row.child(
                            desk::pill(
                                format!("project-detach-{detach_session}"),
                                "Detach",
                                Tone::Quiet,
                                28.,
                                palette,
                                Rc::new(move || {
                                    detach_send(Intent::ChangeMember {
                                        revision,
                                        change: ui::MemberChange::Detach {
                                            project: detach_project.clone(),
                                            session_id: detach_session.clone(),
                                        },
                                    });
                                }),
                            )
                            .aria_label(detach_label),
                        )
                    });
                    row.child(
                        super::action_button_with_body(
                            format!("project-open-{session_id}"),
                            desk::glyph(desk::Glyph::ChevronRight, palette.current_ink),
                            label.clone(),
                            None,
                            Rc::new(move || {
                                send(Intent::SelectSession {
                                    revision,
                                    session_id: session_id.clone(),
                                })
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .size(px(32.))
                        .p_0()
                        .tooltip(crate::gpui_host::icons::hint(&label, palette))
                        .hover(move |style| crate::gpui_host::shell::raise(style, palette)),
                    )
                })
        });
    let attach_key = format!(
        "project-attach-{}-{}",
        state.connection.generation, project.id
    );
    let attach_text = window
        .use_keyed_state(SharedString::from(attach_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let new_dir_key = format!(
        "project-new-dir-{}-{}",
        state.connection.generation, project.id
    );
    let new_dir_text = window
        .use_keyed_state(SharedString::from(new_dir_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let new_title_key = format!(
        "project-new-title-{}-{}",
        state.connection.generation, project.id
    );
    let new_title_text = window
        .use_keyed_state(SharedString::from(new_title_key.clone()), cx, |_, _| {
            Rc::new(RefCell::new(String::new()))
        })
        .read(cx)
        .clone();
    let member_error_state = window.use_keyed_state(
        SharedString::from(format!(
            "project-member-error-{}-{}",
            state.connection.generation, project.id
        )),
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
    let member_controls = revision.filter(|_| !busy).map(|revision| {
        let attach_send = submit.clone();
        let attach_project = project.id.clone();
        let attach_buf = attach_text.clone();
        let attach_err = member_error_state.clone();
        let attach_btn = desk::pill_with_context(
            format!("project-attach-submit-{}", project.id),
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
        );
        let new_send = submit.clone();
        let new_project = project.id.clone();
        let new_project_revision = project.revision;
        let new_dir_buf = new_dir_text.clone();
        let new_title_buf = new_title_text.clone();
        let new_err = member_error_state.clone();
        let new_btn = desk::pill_with_context(
            format!("project-new-member-submit-{}", project.id),
            "New member",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                let directory = new_dir_buf.borrow().trim().to_owned();
                if directory.is_empty() {
                    new_err.update(cx, |slot, cx| {
                        *slot = Some("Enter a directory for the new member Session.".to_owned());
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
        );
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

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedBoardTask {
    title: String,
    state: String,
    owner_id: String,
    dependencies: Option<String>,
    summary: Option<String>,
    lane: SwarmLane,
}

fn parse_board_task(row: &str) -> ParsedBoardTask {
    let parts: Vec<&str> = row.split(" · ").collect();
    let title = parts.first().copied().unwrap_or(row).to_owned();
    let state = parts.get(1).copied().unwrap_or("planned").to_owned();
    let mut owner_id = String::new();
    let mut dependencies = None;
    let mut summary_parts = Vec::new();
    for part in parts.iter().skip(2) {
        if let Some(rest) = part.strip_prefix("Owner ") {
            owner_id = rest.trim().to_owned();
        } else if let Some(rest) = part.strip_prefix("Depends on ") {
            dependencies = Some(rest.trim().to_owned());
        } else if !part.trim().is_empty() {
            summary_parts.push((*part).to_owned());
        }
    }
    let lane = swarm_lane_for_state(&state);
    ParsedBoardTask {
        title,
        state,
        owner_id,
        dependencies,
        summary: (!summary_parts.is_empty()).then(|| summary_parts.join(" · ")),
        lane,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedBoardNode {
    title: String,
    role: String,
    state: String,
    parent_id: Option<String>,
}

fn parse_board_node(row: &str) -> ParsedBoardNode {
    let parts: Vec<&str> = row.split(" · ").collect();
    let title = parts.first().copied().unwrap_or(row).to_owned();
    let role = parts.get(1).copied().unwrap_or("member").to_owned();
    let state = parts.get(2).copied().unwrap_or("unknown").to_owned();
    let parent_id = parts
        .iter()
        .skip(3)
        .find_map(|part| part.strip_prefix("Parent ").map(|p| p.trim().to_owned()));
    ParsedBoardNode {
        title,
        role,
        state,
        parent_id,
    }
}

fn participant_title(project: &ui::ProjectGroup, session_id: &str) -> String {
    std::iter::once(&project.master)
        .chain(&project.members)
        .find(|p| p.session_id == session_id && !p.title.trim().is_empty())
        .map(|p| crate::view::safe_text(&p.title))
        .unwrap_or_else(|| crate::view::safe_text(session_id))
}

fn leading_session_id<'a>(project: &'a ui::ProjectGroup, row: &str) -> Option<&'a str> {
    let head = row.split(" · ").next()?.trim();
    std::iter::once(&project.master)
        .chain(&project.members)
        .find(|p| p.session_id == head)
        .map(|p| p.session_id.as_str())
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
    let parsed_tasks: Vec<ParsedBoardTask> = board
        .tasks
        .iter()
        .map(|row| parse_board_task(row))
        .collect();
    let mut content = div().flex().flex_col().gap_4();

    let mut lanes_row = div().flex().flex_wrap().items_start().gap_3();
    for lane in SwarmLane::ALL {
        let lane_tasks: Vec<&ParsedBoardTask> = parsed_tasks
            .iter()
            .filter(|task| task.lane == lane)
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
                    let open_owner = revision.filter(|_| !task.owner_id.is_empty()).map(|rev| {
                        let send = submit.clone();
                        let owner_id = task.owner_id.clone();
                        let btn_label = format!("Open owner {owner_label}");
                        desk::pill(
                            format!("swarm-task-open-{}-{index}", lane.key()),
                            "Open owner",
                            Tone::Quiet,
                            26.,
                            palette,
                            Rc::new(move || {
                                send(Intent::SelectSession {
                                    revision: rev,
                                    session_id: owner_id.clone(),
                                });
                            }),
                        )
                        .aria_label(btn_label)
                    });
                    col = col.child(
                        div()
                            .id(format!("swarm-task-{}-{index}", lane.key()))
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
                            .when_some(task.dependencies.as_deref(), |card, deps| {
                                card.child(home_text(
                                    &format!("Depends on: {deps}"),
                                    palette.secondary_ink,
                                ))
                            })
                            .when_some(task.summary.as_deref(), |card, summary| {
                                card.child(home_text(summary, palette.secondary_ink))
                            })
                            .when_some(open_owner, |card, btn| {
                                card.child(div().flex().pt_1().child(btn))
                            }),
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
            let display = if label == "Owners" {
                let node = parse_board_node(row);
                let mut line = format!("{} · {} · {}", node.title, node.role, node.state);
                if let Some(parent) = node.parent_id {
                    line.push_str(&format!(
                        " · Parent {}",
                        participant_title(project, &parent)
                    ));
                }
                line
            } else {
                titled(project, row)
            };
            let open_session = revision
                .and_then(|rev| leading_session_id(project, row).map(|sid| (rev, sid.to_owned())))
                .map(|(rev, sid)| {
                    let send = submit.clone();
                    desk::pill(
                        format!("project-{label}-open-{index}"),
                        "Open session",
                        Tone::Quiet,
                        26.,
                        palette,
                        Rc::new(move || {
                            send(Intent::SelectSession {
                                revision: rev,
                                session_id: sid.clone(),
                            });
                        }),
                    )
                });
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
            create_intent(Some(5), "  Release train ", " /synthetic/release "),
            Some(Intent::CreateProject {
                revision: 5,
                name: "Release train".into(),
                directory: "/synthetic/release".into(),
            })
        );
        assert_eq!(create_intent(None, "Build", "/synthetic"), None);
        assert_eq!(create_intent(Some(5), "  ", "/synthetic"), None);
        assert_eq!(create_intent(Some(5), "Build", ""), None);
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
    fn swarm_lane_and_board_parsers_match_workspace_format() {
        assert_eq!(swarm_lane_for_state("pending"), SwarmLane::Planned);
        assert_eq!(swarm_lane_for_state("running"), SwarmLane::Working);
        assert_eq!(swarm_lane_for_state("blocked"), SwarmLane::NeedsInput);
        assert_eq!(swarm_lane_for_state("waiting"), SwarmLane::NeedsInput);
        assert_eq!(swarm_lane_for_state("completed"), SwarmLane::Finished);

        let task = parse_board_task(
            "Build · blocked · Owner ses_lead · Depends on task_prep · Needs review",
        );
        assert_eq!(task.title, "Build");
        assert_eq!(task.state, "blocked");
        assert_eq!(task.owner_id, "ses_lead");
        assert_eq!(task.dependencies.as_deref(), Some("task_prep"));
        assert_eq!(task.summary.as_deref(), Some("Needs review"));
        assert_eq!(task.lane, SwarmLane::NeedsInput);

        let node = parse_board_node("Worker · member · running · Parent ses_lead");
        assert_eq!(node.title, "Worker");
        assert_eq!(node.role, "member");
        assert_eq!(node.state, "running");
        assert_eq!(node.parent_id.as_deref(), Some("ses_lead"));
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
