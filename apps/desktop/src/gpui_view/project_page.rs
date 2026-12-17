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
                Rc::new(move || submit(Intent::RefreshProjectHome)),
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
            .flex_none()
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
        let body = match crate::view::displayable_at(&state.projects, &state.connection) {
            Some((projects, revision)) if !projects.is_empty() => {
                register(&state, projects, revision, &submit, palette, window, cx)
                    .into_any_element()
            }
            Some(_) => message("No Projects were reported.", palette),
            None => match &state.projects {
                Read::Loading => message("Loading Projects…", palette),
                Read::Failed(error) => message(&crate::view::safe_text(error), palette),
                _ => message("Projects unavailable.", palette),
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
            .pb_4()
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
        .map(|project| detail(state, project, revision, submit, palette, window, cx));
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

fn detail(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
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
    let roster_open = *roster.read(cx);
    let board_control = {
        let submit = submit.clone();
        let target = target.clone();
        disclosure(
            format!("project-board-{}", project.id),
            "Execution details",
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
        roster_open && can_toggle_roster,
        can_toggle_roster,
        palette,
        Rc::new(move |cx| {
            if can_toggle_roster {
                roster.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                });
            }
        }),
    );
    let (mode, content) = if let (Some(board), Some(target)) = (board, target) {
        (
            "execution",
            match &board.read {
                Read::Loading => message("Loading execution details…", palette),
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
                            "Retry execution details",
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
                Read::Unavailable => message("Execution details unavailable.", palette),
            },
        )
    } else if roster_open {
        (
            "sessions",
            project_sessions(state, project, revision, submit, palette).into_any_element(),
        )
    } else {
        (
            "home",
            home_reading_track(state, project, revision, submit, palette).into_any_element(),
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

fn home_reading_track(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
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
        .border_t_0()
        .pt_0()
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
    let mut content = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_4()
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
        content = content.child(entries_section(
            project,
            key,
            title,
            entries,
            empty,
            brief_revision,
            submit,
            palette,
        ));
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

fn project_sessions(
    state: &ui::State,
    project: &ui::ProjectGroup,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Div {
    let delete = {
        let submit = submit.clone();
        let intent =
            revision
                .filter(|_| !state.project_busy)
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
        .when(revision.is_none() || state.project_busy, |button| {
            button.opacity(0.55)
        })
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
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(desk::stat_label("Project settings", palette))
                .child(delete),
        )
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
}
