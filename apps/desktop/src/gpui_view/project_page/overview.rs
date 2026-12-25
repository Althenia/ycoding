use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, Entity, FontWeight, Role, Stateful, Window, div, prelude::*, px, rgb,
};

use super::{
    ProjectScreenTarget,
    desk::{self, MONO, Status, Tone},
    message, project_status,
};
use crate::{
    gpui_host::icons::{self, Icon},
    presentation::ShellPalette,
    project_home::controls::{ProjectTaskAction, ProjectWork, preferred_team_root},
    ui::{self, Intent},
    view::safe_text,
};

pub(super) struct OverviewContext<'a> {
    pub(super) state: &'a ui::State,
    pub(super) projects: &'a [ui::ProjectGroup],
    pub(super) revision: Option<u64>,
    pub(super) view_mode: &'a Entity<Option<bool>>,
    pub(super) active_target: &'a Entity<Option<ProjectScreenTarget>>,
    pub(super) submit: &'a Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
}

fn machine_label(state: &ui::State, sessions: usize) -> String {
    match state.connection.mode {
        Some(ui::Mode::Own) => "This Mac".to_owned(),
        Some(ui::Mode::Shared) => "Shared runtime".to_owned(),
        None => match sessions {
            1 => "1 Session".to_owned(),
            count => format!("{count} Sessions"),
        },
    }
}

fn section_eyebrow(label: &str, palette: ShellPalette) -> Div {
    div()
        .pt(px(24.))
        .pb(px(9.))
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(palette.secondary_ink))
        .child(label.to_ascii_uppercase())
}

fn process_status(status: &str) -> Status {
    match status {
        "starting" | "running" | "supervising" => Status::Running,
        "waiting" => Status::Waiting,
        "failed" | "lost" | "timeout" | "memory-limit" => Status::Failed,
        "completed" | "exited" => Status::Done,
        _ => Status::Quiet,
    }
}

fn render_process_rows(
    ctx: &OverviewContext<'_>,
    project: &ui::ProjectGroup,
    work: &ProjectWork,
) -> Vec<AnyElement> {
    let palette = ctx.palette;
    let mut rows = Vec::new();
    let name = safe_text(&project.name);
    let machine = machine_label(ctx.state, 1 + project.members.len());
    for family in &work.families {
        let mut append =
            |selector: String, glyph: Icon, title: String, subtitle: String, status: &str| {
                let group_id = project.id.clone();
                let root_id = family.root_id.clone();
                let revision = ctx.revision;
                let submit = ctx.submit.clone();
                let label = if glyph == Icon::Terminal {
                    format!("Inspect shell {title} in Team")
                } else {
                    format!("Inspect {title} in Team")
                };
                let avatar = div()
                    .flex_none()
                    .size(px(34.))
                    .rounded(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(crate::gpui_host::shell::alpha(palette.accent_graphic, 0.10))
                    .child(icons::icon(glyph, 18., palette.ink));
                let body = div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .min_w_0()
                    .child(avatar)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(subtitle),
                            ),
                    )
                    .child(desk::status_label(status, process_status(status), palette));
                let row = super::super::action_button_with_context(
                    selector.clone(),
                    body,
                    label,
                    None,
                    Rc::new(move |_| {
                        if let Some(rev) = revision {
                            submit(Intent::OpenProjectTeam {
                                revision: rev,
                                group_id: group_id.clone(),
                                root_session_id: root_id.clone(),
                            });
                        }
                    }),
                )
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .w_full()
                .h(px(69.))
                .flex_none()
                .pl(px(1.))
                .pr(px(3.))
                .border_b_1()
                .border_color(rgb(palette.divider))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette));
                rows.push(row.into_any_element());
            };
        for task in &family.tasks {
            let title = safe_text(&task.title);
            let label = task.agent.as_deref().map_or_else(
                || title.clone(),
                |agent| format!("{}  {title}", safe_text(agent)),
            );
            append(
                format!("project-task-{}-{}", project.id, task.session_id),
                Icon::Bot,
                label,
                format!("{name} · {machine}"),
                &task.state,
            );
        }
        for shell in &family.shells {
            let owner = std::iter::once(&project.master)
                .chain(&project.members)
                .find(|entry| entry.session_id == shell.owner_id)
                .map(|entry| safe_text(&entry.title))
                .or_else(|| shell.owner_title.as_deref().map(safe_text))
                .unwrap_or_else(|| safe_text(&shell.owner_id));
            append(
                format!("project-shell-{}-{}", project.id, shell.id),
                Icon::Terminal,
                safe_text(&shell.command),
                format!("{name} · {machine} · {owner}"),
                &shell.status,
            );
        }
    }
    rows
}

fn project_card(
    ctx: &OverviewContext<'_>,
    index: usize,
    project: &ui::ProjectGroup,
) -> Stateful<Div> {
    let palette = ctx.palette;
    let name = safe_text(&project.name);
    let sessions: Vec<&ui::Participant> = std::iter::once(&project.master)
        .chain(&project.members)
        .collect();
    let work_read = ctx.state.project_home.controls.work_for(ctx.state, project);
    let work = work_read.and_then(|read| read.work.value.as_ref());
    let control_pending = ctx
        .state
        .project_home
        .controls
        .pending
        .contains(&project.id);
    let can_restart = ctx
        .state
        .project_home
        .controls
        .can_restart(ctx.state, project);
    let control_error = ctx.state.project_home.controls.errors.get(&project.id);
    let accent_color = if index % 2 == 1 {
        palette.note_graphic
    } else {
        palette.accent_graphic
    };

    let remove_btn = {
        let submit = ctx.submit.clone();
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let revision = ctx.revision;
        let selector = format!("project-remove-list-{}", project.id);
        let enabled = revision.is_some() && !control_pending;
        super::super::action_button_with_context(
            selector.clone(),
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(36.))
                .child(icons::icon(Icon::Close, 14., palette.secondary_ink)),
            format!("Remove {name} from list"),
            None,
            Rc::new(move |_| {
                if let Some(rev) = revision
                    && !control_pending
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: ProjectTaskAction::Remove,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .rounded(px(8.))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .when(!enabled, |button| button.opacity(0.45))
    };

    let running_label = {
        let selector = format!("project-running-count-{}", project.id);
        let (text, color) = match work_read {
            Some(read) if read.work.value.is_some() => {
                let count = read
                    .work
                    .value
                    .as_ref()
                    .map_or(0, ProjectWork::running_count);
                let color = if count > 0 {
                    palette.current_ink
                } else {
                    palette.secondary_ink
                };
                (format!("{count} running"), color)
            }
            Some(read) if read.work.error.is_some() => {
                ("counts unavailable".to_owned(), palette.danger_ink)
            }
            _ => ("Checking…".to_owned(), palette.secondary_ink),
        };
        desk::tabular(
            div()
                .id(selector.clone())
                .debug_selector(move || selector)
                .font_family(MONO)
                .text_size(px(12.5))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color)),
        )
        .child(text)
    };

    let home_link = {
        let selector = format!("project-open-home-{}", project.id);
        let submit = ctx.submit.clone();
        let group_id = project.id.clone();
        let view_mode = ctx.view_mode.clone();
        let active_target = ctx.active_target.clone();
        let body = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icons::icon(Icon::Sessions, 14., palette.current_ink))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette.current_ink))
                            .child("Project Home"),
                    ),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(13.))
                    .text_color(rgb(palette.current_ink))
                    .child("→"),
            );
        super::super::action_button_with_context(
            selector.clone(),
            body,
            format!("Open Project Home for {name}"),
            None,
            Rc::new(move |cx| {
                view_mode.update(cx, |slot, cx| {
                    *slot = Some(false);
                    cx.notify();
                });
                active_target.update(cx, |slot, _| {
                    *slot = Some(ProjectScreenTarget::Home);
                });
                submit(Intent::SelectProject(group_id.clone()));
            }),
        )
        .debug_selector(move || selector)
        .w_full()
        .flex()
        .items_center()
        .min_h(px(34.))
        .rounded(px(8.))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
    };

    let session_rows: Vec<AnyElement> = sessions
        .iter()
        .map(|entry| {
            let selector = format!("project-session-{}-{}", project.id, entry.session_id);
            let title = safe_text(&entry.title);
            let is_master = entry.session_id == project.master.session_id;
            let submit = ctx.submit.clone();
            let revision = ctx.revision;
            let session_id = entry.session_id.clone();
            let aria = if is_master {
                format!("Open Master conversation for {name}")
            } else {
                format!("Open session {title}")
            };
            let body = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .flex_1()
                        .child(icons::icon(Icon::Chat, 14., palette.secondary_ink))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .text_color(rgb(palette.ink))
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("↗"),
                );
            super::super::action_button_with_context(
                selector.clone(),
                body,
                aria,
                None,
                Rc::new(move |_| {
                    if let Some(rev) = revision {
                        submit(Intent::SelectSession {
                            revision: rev,
                            session_id: session_id.clone(),
                        });
                    }
                }),
            )
            .debug_selector(move || selector)
            .w_full()
            .flex()
            .items_center()
            .min_h(px(34.))
            .rounded(px(8.))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            .into_any_element()
        })
        .collect();

    let process_section: AnyElement = if let Some(work) = work {
        let mut rows = render_process_rows(ctx, project, work);
        if work.shortened {
            let selector = format!("project-commands-shortened-{}", project.id);
            rows.push(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector)
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Not all commands are listed")
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("No processes")
                .into_any_element()
        } else {
            div().flex().flex_col().children(rows).into_any_element()
        }
    } else if let Some(error) = work_read.and_then(|read| read.work.error.as_deref()) {
        div()
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(palette.danger_ink))
            .child(safe_text(error))
            .into_any_element()
    } else {
        div()
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child("Loading processes…")
            .into_any_element()
    };

    let team_btn = {
        let selector = format!("project-open-team-{}", project.id);
        let submit = ctx.submit.clone();
        let revision = ctx.revision;
        let group_id = project.id.clone();
        let root_session_id = preferred_team_root(project, work);
        desk::pill(
            selector.clone(),
            "Team",
            Tone::Quiet,
            35.,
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

    let task_control = if can_restart {
        let selector = format!("project-restart-{}", project.id);
        let submit = ctx.submit.clone();
        let revision = ctx.revision;
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let enabled = revision.is_some() && !control_pending;
        desk::pill(
            selector.clone(),
            "Restart tasks",
            Tone::Primary,
            35.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision
                    && !control_pending
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: ProjectTaskAction::Restart,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(!enabled, |button| button.opacity(0.55))
    } else {
        let selector = format!("project-stop-{}", project.id);
        let submit = ctx.submit.clone();
        let revision = ctx.revision;
        let group_id = project.id.clone();
        let group_revision = project.revision;
        let enabled = revision.is_some() && !control_pending;
        desk::pill(
            selector.clone(),
            "Stop tasks",
            Tone::Danger,
            35.,
            palette,
            Rc::new(move || {
                if let Some(rev) = revision
                    && !control_pending
                {
                    submit(Intent::ControlProjectTasks {
                        revision: rev,
                        group_id: group_id.clone(),
                        group_revision,
                        action: ProjectTaskAction::Stop,
                    });
                }
            }),
        )
        .debug_selector(move || selector)
        .when(!enabled, |button| button.opacity(0.55))
    };

    let card_id = format!("project-card-{}", project.id);
    div()
        .id(card_id.clone())
        .debug_selector(move || card_id)
        .role(Role::Group)
        .aria_label(format!("Project {name}"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(18.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(crate::gpui_host::shell::mix(
            palette.chrome,
            palette.sheet,
            0.5,
        )))
        .px(px(23.))
        .pt(px(18.))
        .pb(px(21.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .flex_1()
                        .child(icons::icon(Icon::Folder, 24., accent_color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(19.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(name),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_none()
                        .when(!project.active, |end| {
                            end.child(project_status(project, palette))
                        })
                        .child(remove_btn),
                ),
        )
        .child(
            div()
                .mt_2()
                .mb(px(20.))
                .flex()
                .min_w_0()
                .font_family(MONO)
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(rgb(palette.secondary_ink))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(safe_text(&project.master.directory)),
                )
                .child(div().flex_none().child(format!(
                    " \u{b7} {}",
                    super::super::branch_text(
                        ctx.state,
                        &project.master.session_id,
                        ctx.revision,
                        ctx.submit,
                    )
                ))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pb_4()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(machine_label(ctx.state, sessions.len())),
                )
                .child(running_label),
        )
        .child(home_link)
        .child(section_eyebrow("Sessions", palette))
        .child(div().flex().flex_col().children(session_rows))
        .child(section_eyebrow("Team & processes", palette))
        .child(process_section)
        .when_some(control_error, |card, error| {
            let selector = format!("project-control-error-{}", project.id);
            card.child(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector)
                    .role(Role::Alert)
                    .mt_3()
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(safe_text(error)),
            )
        })
        .child(
            div()
                .mt(px(18.))
                .pt(px(9.))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(team_btn)
                .child(task_control),
        )
}

pub(super) fn render(ctx: OverviewContext<'_>, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let palette = ctx.palette;
    let visible_projects: Vec<&ui::ProjectGroup> = ctx
        .projects
        .iter()
        .filter(|project| !ctx.state.project_home.controls.is_removed(&project.id))
        .collect();
    let removed_projects: Vec<&ui::ProjectGroup> = ctx
        .projects
        .iter()
        .filter(|project| ctx.state.project_home.controls.is_removed(&project.id))
        .collect();
    let scroll = window
        .use_keyed_state("projects-overview-offset", cx, |_, _| {
            gpui::ScrollHandle::new()
        })
        .read(cx)
        .clone();
    let width = (window.viewport_size().width * 0.92).min(px(1020.));
    let columns = if width >= px(745.) && visible_projects.len() > 1 {
        2
    } else {
        1
    };
    let grid: AnyElement = if visible_projects.is_empty() {
        desk::sheet_card(palette)
            .id("projects-all-removed")
            .debug_selector(|| "projects-all-removed".into())
            .w_full()
            .p_6()
            .gap_2()
            .child(desk::stat_label("Projects removed from list", palette))
            .child(message(
                "Removed projects keep their files and stopped state. Use Restore below to show them again.",
                palette,
            ))
            .into_any_element()
    } else {
        let mut grid_rows = Vec::new();
        for (row_index, chunk) in visible_projects.chunks(columns).enumerate() {
            let mut row = div().w_full().flex().items_start().gap(px(15.)).min_w_0();
            for (col_index, project) in chunk.iter().enumerate() {
                row = row.child(project_card(&ctx, row_index * columns + col_index, project));
            }
            for _ in chunk.len()..columns {
                row = row.child(div().flex_1().min_w_0());
            }
            grid_rows.push(row);
        }
        div()
            .id("projects-overview-grid")
            .debug_selector(|| "projects-overview-grid".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(15.))
            .children(grid_rows)
            .into_any_element()
    };

    let restore_strip = (!removed_projects.is_empty()).then(|| {
        let pills = removed_projects.iter().map(|project| {
            let submit = ctx.submit.clone();
            let id = project.id.clone();
            let label = format!("Restore {}", safe_text(&project.name));
            let selector = format!("project-restore-{}", project.id);
            desk::pill(
                selector.clone(),
                &label,
                Tone::Quiet,
                30.,
                palette,
                Rc::new(move || submit(Intent::RestoreProjectFromList(id.clone()))),
            )
            .debug_selector(move || selector)
        });
        div()
            .id("projects-removed-footer")
            .debug_selector(|| "projects-removed-footer".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .pt_2()
            .children(pills)
    });

    div()
        .id("projects-overview-scroll")
        .w_full()
        .max_w(width)
        .mx_auto()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex_col()
        .gap_4()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .child(grid)
        .children(restore_strip)
}
