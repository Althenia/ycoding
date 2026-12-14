use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Div, Entity, FontWeight, Role, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use super::desk::{self, MONO, Status, Tone};
use crate::{
    presentation::ShellPalette,
    ui::{self, Intent, ProjectBoardTarget, Read},
};

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            state,
            submit,
            palette,
        } = self;
        let ready = state.connection.revision().is_some();
        let creating = window.use_keyed_state("projects-create-open", cx, |_, _| false);
        let open = *creating.read(cx);
        let refresh = {
            let submit = submit.clone();
            desk::pill(
                "projects-refresh".into(),
                "Refresh",
                Tone::Quiet,
                32.,
                palette,
                Rc::new(move || submit(Intent::Refresh)),
            )
            .when(!ready, |button| button.opacity(0.55))
        };
        let new_project = {
            let creating = creating.clone();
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
                    })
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
            .pb_4()
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(div().flex_1().min_w_0().child(desk::page_title(
                "Coordination · Projects",
                "Projects",
                palette,
            )))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_4()
                    .child(refresh)
                    .child(new_project),
            );
        let form =
            (open && ready).then(|| create_form(&state, &submit, &creating, palette, window, cx));
        let body = match &state.workspace {
            Read::Unavailable => message("Projects unavailable.", palette),
            Read::Loading => message("Loading Projects…", palette),
            Read::Failed(error) => message(&crate::view::safe_text(error), palette),
            Read::Ready(_) => match (
                crate::view::displayable_at(&state.workspace, &state.connection),
                crate::view::displayable_at(&state.projects, &state.connection),
            ) {
                (None, _) => message("Projects unavailable.", palette),
                (_, Some((projects, revision))) if !projects.is_empty() => {
                    register(&state, projects, revision, &submit, palette, window, cx)
                        .into_any_element()
                }
                _ => message("No Projects were reported.", palette),
            },
        };
        div()
            .id("workspace-rows")
            .role(Role::Group)
            .aria_label("Workspace")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_4()
            .pt_6()
            .pb_8()
            .overflow_y_scroll()
            .child(head)
            .children(form)
            .child(body)
    }
}

fn create_intent(revision: Option<u64>, name: &str, directory: &str) -> Option<Intent> {
    let (name, directory) = (name.trim(), directory.trim());
    (!name.is_empty() && !directory.is_empty()).then_some(Intent::CreateProject {
        revision: revision?,
        name: name.to_owned(),
        directory: directory.to_owned(),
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
        desk::pill_with_context(
            "projects-create".into(),
            "Create project",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                let [name, directory] = texts.each_ref().map(|text| text.borrow().clone());
                let Some(intent) = create_intent(revision, &name, &directory) else {
                    return;
                };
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
                .child("Name it, then choose the directory for its master Session."),
        )
        .child(fields)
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

fn register(
    state: &ui::State,
    projects: &[ui::ProjectGroup],
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let list = desk::MasterList::new(
        "projects",
        projects.iter().map(|project| project.id.clone()).collect(),
        window,
        cx,
    );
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
            list.select(index),
        )
        .track_focus(&list.focus[index])
        .w_full()
        .px_3()
        .py_2()
        .rounded_none()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .hover(move |style| style.bg(rgb(palette.hover)))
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
        .w(px(292.))
        .bg(rgb(palette.chrome))
        .border_r_1()
        .border_color(rgb(palette.divider))
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .on_key_down(list.on_key())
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
        .children(rows);
    let detail = projects
        .get(list.selected)
        .map(|project| detail(state, project, revision, submit, palette, window, cx));
    div()
        .flex()
        .items_start()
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

fn detail(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let target = revision.map(|revision| ProjectBoardTarget {
        revision,
        group_id: project.id.clone(),
        group_revision: project.revision,
    });
    let open = target.as_ref().and_then(|target| {
        state
            .project_board
            .as_ref()
            .filter(|board| &board.target == target)
    });
    let name = crate::view::safe_text(&project.name);
    let label = if open.is_some() {
        "Hide board"
    } else {
        "Open board"
    };
    let button_id = format!("project-board-{}", project.id);
    let aria = format!("{label}: {name}");
    let control = if let Some(toggle) = target.clone() {
        let action = submit.clone();
        super::action_button_with_body(
            button_id,
            div()
                .flex()
                .gap_1()
                .items_center()
                .child(desk::glyph(
                    if open.is_some() {
                        desk::Glyph::ChevronDown
                    } else {
                        desk::Glyph::ChevronRight
                    },
                    palette.current_ink,
                ))
                .child(label),
            aria,
            None,
            Rc::new(move || action(Intent::ToggleProjectBoard(toggle.clone()))),
        )
        .aria_expanded(open.is_some())
        .text_color(rgb(palette.current_ink))
        .hover(move |style| style.bg(rgb(palette.hover)))
    } else {
        super::disabled_button(button_id, label, aria).text_color(rgb(palette.tertiary_ink))
    }
    .flex_none()
    .flex()
    .items_center()
    .h(px(32.))
    .px_2()
    .py_0()
    .rounded(px(6.))
    .text_size(px(13.))
    .font_weight(FontWeight::SEMIBOLD);
    let delete = {
        let submit = submit.clone();
        let intent = revision.map(|revision| Intent::DeleteProject {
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
        .when(revision.is_none(), |button| button.opacity(0.55))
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
                            .font_family(MONO)
                            .text_size(px(12.))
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
                        .hover(move |style| style.bg(rgb(palette.hover))),
                    )
                })
        });
    let mut pane = desk::sheet_card(palette)
        .id(format!("project-detail-{}", project.id))
        .debug_selector({
            let id = format!("project-detail-{}", project.id);
            move || id
        })
        .role(Role::Group)
        .aria_label(format!("Project {name}"))
        .flex_1()
        .gap_5()
        .px(px(28.))
        .py(px(24.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .pb_4()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_3()
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .font_family(desk::SERIF)
                                .text_size(px(26.))
                                .line_height(px(34.))
                                .text_color(rgb(palette.ink))
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(crate::view::safe_text(&project.master.directory)),
                        ),
                )
                .child(project_status(project, palette)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(desk::stat_label(
                            "Roster · master & member Sessions",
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
                        .overflow_hidden()
                        .children(roster),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .ml(px(-8.))
                .child(control)
                .child(delete),
        );
    if let (Some(board), Some(target)) = (open, target) {
        pane = pane.child(match &board.read {
            Read::Loading => message("Loading Project Board…", palette).into_any_element(),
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
                        "Retry board",
                        Tone::Quiet,
                        32.,
                        palette,
                        Rc::new(move || action(Intent::RetryProjectBoard(target.clone()))),
                    ))
                    .into_any_element()
            }
            Read::Ready(board) => {
                board_rows(board, &project.id, palette, window, cx).into_any_element()
            }
            Read::Unavailable => message("Project Board unavailable.", palette),
        });
    }
    pane
}

fn board_rows(
    board: &ui::ProjectBoard,
    project: &str,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let mut content = div().flex().flex_col().gap_4();
    for (label, rows) in [
        ("Participants", &board.nodes),
        ("Tasks", &board.tasks),
        ("Handoffs", &board.handoffs),
        ("Reviews", &board.reviews),
    ] {
        let expanded = window.use_keyed_state(
            SharedString::from(format!("board-{project}-{label}")),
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
        .hover(move |style| style.bg(rgb(palette.hover)));
        let mut section = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_3()
            .border_t_1()
            .border_color(rgb(palette.divider))
            .child(header);
        for (index, row) in rows.iter().enumerate().filter(|_| open) {
            section = section.child(
                div()
                    .id(format!("project-{label}-{index}"))
                    .debug_selector(move || format!("project-{label}-{index}"))
                    .px_3()
                    .py_2()
                    .border_l_1()
                    .border_color(rgb(palette.divider))
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .text_color(rgb(palette.ink))
                    .child(crate::view::safe_text(row)),
            );
        }
        content = content.child(section);
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
