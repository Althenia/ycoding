use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, FontWeight, Role, Stateful, Window, canvas as drawing, div, prelude::*,
    px, rgb,
};

use super::{
    desk::{self, MONO, Status},
    project_page::message,
};
use crate::{
    gpui_host::{atelier::empty::paint_mountains, shell as host_shell},
    presentation::ShellPalette,
    ui::{self, DisplayValue, Intent, Read},
};

const COORD_ITEMS: &[(usize, &str)] = &[
    (81, "Workspaces"),
    (82, "New project"),
    (83, "Project Home"),
    (84, "Project members"),
    (85, "Project settings"),
    (86, "Swarm board"),
    (87, "Office floor"),
];

#[derive(Clone, Default)]
pub struct WorkspaceActions {
    pub add_folder: Option<Rc<dyn Fn()>>,
    pub new_chat: Option<Rc<dyn Fn(String)>>,
    pub open_screen: Option<Rc<dyn Fn(usize)>>,
}

fn middle_truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars <= 3 {
        return text.to_owned();
    }
    let keep = max_chars - 1;
    let head_len = keep / 2;
    let tail_len = keep - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(count - tail_len).collect();
    format!("{head}…{tail}")
}

fn field<'a>(row: &'a ui::DisplayRow, key: &str) -> Option<&'a DisplayValue> {
    match &row.details {
        DisplayValue::Fields(fields) => fields.get(key),
        _ => None,
    }
}

fn field_text(row: &ui::DisplayRow, key: &str) -> Option<String> {
    match field(row, key)? {
        DisplayValue::Text(text) if !text.is_empty() => Some(crate::view::safe_text(text)),
        _ => None,
    }
}

fn availability(row: &ui::DisplayRow, palette: ShellPalette) -> Option<Div> {
    match field(row, "available")? {
        DisplayValue::Flag(true) => Some(desk::status_label("available", Status::Done, palette)),
        DisplayValue::Flag(false) => {
            Some(desk::status_label("unavailable", Status::Failed, palette))
        }
        _ => None,
    }
}

fn sessions(row: &ui::DisplayRow) -> Option<String> {
    match field(row, "sessions")? {
        DisplayValue::Number(count) if *count == 1. => Some("1 Session".into()),
        DisplayValue::Number(count) => Some(format!("{count} Sessions")),
        _ => None,
    }
}

fn owner(row: &ui::DisplayRow, connection: &ui::Connection) -> Option<String> {
    field_text(row, "owner").or_else(|| match connection.mode {
        Some(ui::Mode::Own) => Some("This Mac".to_owned()),
        Some(ui::Mode::Shared) => Some("Shared runtime".to_owned()),
        None => None,
    })
}

/// The Workspaces page: the registered directories beside the selected one's detail, which
/// lists every reported directory of the same project as its working copies.
#[derive(IntoElement)]
pub(super) struct Catalog {
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) actions: WorkspaceActions,
    pub(super) palette: ShellPalette,
}

impl RenderOnce for Catalog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            state,
            submit,
            actions,
            palette,
        } = self;
        let body = match &state.workspace {
            Read::Unavailable => message("Workspace unavailable.", palette),
            Read::Loading => message("Opening your workspace…", palette),
            Read::Failed(error) => message(&crate::view::safe_text(error), palette),
            Read::Ready(_) => {
                match crate::view::displayable_at(&state.workspace, &state.connection) {
                    None => message("Workspace unavailable.", palette),
                    Some((rows, _)) if rows.is_empty() => {
                        message("No workspaces were reported.", palette)
                    }
                    Some((rows, revision)) => catalog(
                        rows,
                        revision,
                        &state.connection,
                        &submit,
                        &actions,
                        palette,
                        window,
                        cx,
                    )
                    .into_any_element(),
                }
            }
        };
        shell(body, &actions, palette)
    }
}

fn coord_nav(actions: &WorkspaceActions, palette: ShellPalette) -> Stateful<Div> {
    let items = COORD_ITEMS.iter().map(|&(id, label)| {
        let active = id == 81;
        let open = actions.open_screen.clone();
        let selector = format!("workspace-coord-{id}");
        super::action_button(
            selector.clone(),
            label.into(),
            label.into(),
            Some(active),
            Rc::new(move || {
                if let Some(open) = &open {
                    open(id);
                }
            }),
        )
        .debug_selector(move || selector.clone())
        .w_full()
        .h(px(34.))
        .px_3()
        .flex()
        .items_center()
        .rounded_none()
        .text_size(px(13.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(rgb(if active {
            palette.current_ink
        } else {
            palette.secondary_ink
        }))
        .when(active, |item| {
            item.bg(rgb(palette.selected))
                .pl(px(9.))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
        .when(!active, |item| {
            item.hover(move |style| host_shell::raise(style, palette))
        })
    });
    div()
        .id("workspace-coord-nav")
        .debug_selector(|| "workspace-coord-nav".into())
        .role(Role::Group)
        .aria_label("Project coordination")
        .w(px(212.))
        .flex_none()
        .flex()
        .flex_col()
        .gap_0p5()
        .py_6()
        .bg(rgb(palette.chrome))
        .border_r_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .px_3()
                .pb_2()
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.tertiary_ink))
                .child("PROJECT COORDINATION"),
        )
        .children(items)
}

fn shell(body: AnyElement, actions: &WorkspaceActions, palette: ShellPalette) -> AnyElement {
    div()
        .id("workspace-rows")
        .role(Role::Group)
        .aria_label("Workspace")
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(coord_nav(actions, palette))
        .child(
            div()
                .id("workspace-body-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .gap_4()
                .px_8()
                .pt_6()
                .pb_8()
                .overflow_y_scroll()
                .child(desk::page_title(
                    "Project coordination · Workspaces",
                    "Workspaces",
                    palette,
                ))
                .child(body),
        )
        .into_any_element()
}

fn hero_card(
    row: &ui::DisplayRow,
    connection: &ui::Connection,
    palette: ShellPalette,
) -> Stateful<Div> {
    let full_path = directory(row).unwrap_or_else(|| crate::view::safe_text(&row.title));
    let display_path = middle_truncate(&full_path, 48);
    let subtitle = [
        owner(row, connection),
        field_text(row, "branch").map(|branch| format!("branch {branch}")),
        sessions(row),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    div()
        .id("workspace-hero")
        .debug_selector(|| "workspace-hero".into())
        .role(Role::Group)
        .aria_label(format!("Current workspace {full_path}"))
        .relative()
        .w_full()
        .h(px(154.))
        .flex_none()
        .flex()
        .items_center()
        .overflow_hidden()
        .rounded(px(12.))
        .bg(rgb(palette.chrome))
        .border_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(462.))
                .h(px(154.))
                .child(
                    drawing(
                        |_, _, _| (),
                        move |bounds, (), window, _| paint_mountains(window, bounds, palette),
                    )
                    .size_full(),
                )
                .child(div().absolute().inset_0().bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(rgb(palette.chrome), 0.),
                    gpui::linear_color_stop(host_shell::alpha(palette.chrome, 0.), 0.55),
                ))),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .max_w(gpui::relative(0.68))
                .px_6()
                .child(desk::stat_label("Current workspace", palette))
                .child(
                    div()
                        .text_size(px(22.))
                        .line_height(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .truncate()
                        .child(display_path),
                )
                .when(!subtitle.is_empty(), |copy| {
                    copy.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgb(palette.secondary_ink))
                            .truncate()
                            .child(subtitle),
                    )
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn catalog(
    rows: &[ui::DisplayRow],
    revision: Option<u64>,
    connection: &ui::Connection,
    submit: &Rc<dyn Fn(Intent)>,
    actions: &WorkspaceActions,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let list = desk::MasterList::new(
        "workspaces",
        rows.iter()
            .enumerate()
            .map(|(index, row)| directory(row).unwrap_or_else(|| index.to_string()))
            .collect(),
        window,
        cx,
    );
    let details_open = window.use_keyed_state("workspace-details-open", cx, |_, _| false);
    let expanded = *details_open.read(cx);
    let selected_row = &rows[list.selected];
    let selected_dir = directory(selected_row);
    let roots = rows
        .iter()
        .filter_map(|row| field_text(row, "worktree"))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let entries = rows.iter().enumerate().map(|(index, row)| {
        let selected = index == list.selected;
        let title = crate::view::safe_text(&row.title);
        let meta = [
            owner(row, connection),
            Some(title.clone()),
            field_text(row, "branch").map(|branch| format!("branch {branch}")),
            sessions(row),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let body = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .font_weight(FontWeight::NORMAL)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(13.5))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette.ink))
                            .child(directory(row).unwrap_or_else(|| title.clone())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_none()
                    .children(availability(row, palette))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(if selected {
                                palette.current_ink
                            } else {
                                palette.tertiary_ink
                            }))
                            .child(if selected { "✓" } else { "›" }),
                    ),
            );
        super::action_button_with_context(
            format!("workspace-row-{index}"),
            body,
            format!("Workspace {title}"),
            Some(selected),
            list.select(index),
        )
        .track_focus(&list.focus[index])
        .w_full()
        .px(px(20.))
        .py(px(12.))
        .rounded_none()
        .border_t_1()
        .border_color(rgb(palette.divider))
        .hover(move |style| host_shell::raise(style, palette))
        .when(selected, |row| {
            row.bg(rgb(palette.selected))
                .pl(px(17.))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
    });
    let register = div()
        .id("workspace-register")
        .debug_selector(|| "workspace-register".into())
        .role(Role::List)
        .aria_label("Registered workspaces")
        .w_full()
        .flex()
        .flex_col()
        .min_w_0()
        .bg(rgb(palette.chrome))
        .border_1()
        .border_color(rgb(palette.divider))
        .rounded(px(10.))
        .overflow_hidden()
        .on_key_down(list.on_key())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(20.))
                .py(px(10.))
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .text_color(rgb(palette.tertiary_ink))
                .child(format!("WORKSPACES ({})", rows.len()))
                .child(match roots {
                    1 => "1 root".to_owned(),
                    count => format!("{count} roots"),
                }),
        )
        .children(entries);

    let add_folder = actions.add_folder.clone();
    let new_chat = actions.new_chat.clone();
    let open_new_project = actions.open_screen.clone();
    let refresh_submit = submit.clone();
    let action_bar = div()
        .id("workspace-actions")
        .debug_selector(|| "workspace-actions".into())
        .role(Role::Group)
        .aria_label("Workspace actions")
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            super::action_button(
                "workspace-add-folder".into(),
                "Add folder".into(),
                "Add folder".into(),
                None,
                Rc::new(move || {
                    if let Some(add_folder) = &add_folder {
                        add_folder();
                    }
                }),
            )
            .debug_selector(|| "workspace-add-folder".into()),
        )
        .child(
            super::action_button(
                "workspace-new-chat".into(),
                "New chat".into(),
                "New chat in selected workspace".into(),
                None,
                Rc::new(move || {
                    if let (Some(new_chat), Some(dir)) = (&new_chat, &selected_dir) {
                        new_chat(dir.clone());
                    }
                }),
            )
            .debug_selector(|| "workspace-new-chat".into()),
        )
        .child(
            super::action_button(
                "workspace-new-project".into(),
                "New project".into(),
                "New project".into(),
                None,
                Rc::new(move || {
                    if let Some(open) = &open_new_project {
                        open(82);
                    }
                }),
            )
            .debug_selector(|| "workspace-new-project".into()),
        )
        .child(
            super::action_button(
                "workspace-refresh".into(),
                "Refresh".into(),
                "Refresh workspaces".into(),
                None,
                Rc::new(move || refresh_submit(Intent::Refresh)),
            )
            .debug_selector(|| "workspace-refresh".into()),
        );

    let toggle_state = details_open.clone();
    let toggle_label = if expanded {
        "▾ Workspace details"
    } else {
        "▸ Workspace details"
    };
    let disclosure = div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .id("workspace-details-toggle")
                .debug_selector(|| "workspace-details-toggle".into())
                .role(Role::Button)
                .aria_label("Toggle workspace details")
                .aria_expanded(expanded)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.divider))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(palette.ink))
                .hover(move |style| host_shell::raise(style, palette))
                .child(toggle_label)
                .on_click(move |_, _, cx| {
                    toggle_state.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                }),
        )
        .when(expanded, |section| {
            section.child(detail(
                rows,
                list.selected,
                revision,
                connection,
                submit,
                palette,
            ))
        });

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .child(hero_card(selected_row, connection, palette))
        .child(register)
        .child(action_bar)
        .child(disclosure)
}

fn detail(
    rows: &[ui::DisplayRow],
    index: usize,
    revision: Option<u64>,
    connection: &ui::Connection,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let row = &rows[index];
    let title = crate::view::safe_text(&row.title);
    let project = field_text(row, "projectID");
    let copies: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(other, candidate)| {
            *other == index
                || project.as_ref().is_some_and(|project| {
                    field_text(candidate, "projectID").as_ref() == Some(project)
                })
        })
        .collect();
    let copy_rows = copies.iter().map(|(other, copy)| {
        let id = format!("workspace-copy-{other}");
        div()
            .id(id.clone())
            .debug_selector(move || id)
            .role(Role::Row)
            .flex()
            .items_center()
            .gap_4()
            .min_h(px(48.))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .min_w(px(120.))
                    .max_w(px(200.))
                    .flex_shrink(1.)
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(crate::view::safe_text(&copy.title)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO)
                    .text_size(px(12.5))
                    .text_color(rgb(palette.secondary_ink))
                    .children(directory(copy)),
            )
            .children(availability(copy, palette))
            .children(sessions(copy).map(|count| {
                div()
                    .w(px(112.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(count)
            }))
    });
    let open = row
        .session_id
        .clone()
        .zip(revision)
        .map(|(session_id, revision)| {
            let action = submit.clone();
            super::action_button(
                format!("workspace-session-{index}"),
                "Open Session →".into(),
                format!("Open Session: {title}"),
                None,
                Rc::new(move || {
                    action(Intent::SelectSession {
                        revision,
                        session_id: session_id.clone(),
                    })
                }),
            )
            .text_color(rgb(palette.current_ink))
            .font_weight(FontWeight::SEMIBOLD)
        });
    let id = format!("workspace-detail-{index}");
    desk::sheet_card(palette)
        .id(id.clone())
        .debug_selector(move || id)
        .role(Role::Group)
        .aria_label(format!("Workspace {title}"))
        .flex_1()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_4()
                .px(px(28.))
                .py(px(22.))
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .font_family(desk::SERIF)
                                        .text_size(px(26.))
                                        .line_height(px(34.))
                                        .text_color(rgb(palette.ink))
                                        .child(title.clone()),
                                )
                                .children(availability(row, palette)),
                        )
                        .children(directory(row).map(|path| {
                            div()
                                .font_family(MONO)
                                .text_size(px(12.5))
                                .text_color(rgb(palette.secondary_ink))
                                .child(path)
                        }))
                        .children(field_text(row, "worktree").map(|root| {
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(format!("project root {root}"))
                        }))
                        .children(field_text(row, "branch").map(|branch| {
                            let id = format!("workspace-branch-{index}");
                            div()
                                .id(id.clone())
                                .debug_selector(move || id)
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(format!("branch {branch}"))
                        }))
                        .children(owner(row, connection).map(|owner| {
                            let id = format!("workspace-owner-{index}");
                            div()
                                .id(id.clone())
                                .debug_selector(move || id)
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(format!("owner {owner}"))
                        })),
                )
                .children(open),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .px(px(28.))
                .py(px(20.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(desk::stat_label("Tracked working copies", palette))
                        .child(desk::stat_label(
                            &match copies.len() {
                                1 => "1 directory".to_owned(),
                                count => format!("{count} directories"),
                            },
                            palette,
                        )),
                )
                .children(copy_rows),
        )
}

fn directory(row: &ui::DisplayRow) -> Option<String> {
    match &row.details {
        DisplayValue::Fields(fields) => match fields.get("directory")? {
            DisplayValue::Text(path) => Some(crate::view::safe_text(path)),
            _ => None,
        },
        DisplayValue::Text(text) => Some(crate::view::safe_text(text)),
        _ => None,
    }
}

pub(super) fn page(
    state: &ui::State,
    submit: Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> AnyElement {
    let body = match &state.workspace {
        Read::Unavailable => message("Workspace unavailable.", palette),
        Read::Loading => message("Opening your workspace…", palette),
        Read::Failed(error) => message(&crate::view::safe_text(error), palette),
        Read::Ready(_) => match crate::view::displayable_at(&state.workspace, &state.connection) {
            None => message("Workspace unavailable.", palette),
            Some((rows, _)) if rows.is_empty() => {
                message("Nothing was reported for this view.", palette)
            }
            Some((rows, revision)) => desk::sheet_card(palette)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(24.))
                        .py(px(14.))
                        .text_size(px(crate::presentation::tokens::LABEL.size))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(format!("WORKSPACES ({})", rows.len()))
                        .child(match rows.len() {
                            1 => "1 root".to_owned(),
                            count => format!("{count} roots"),
                        }),
                )
                .children(
                    rows.iter()
                        .enumerate()
                        .map(|(index, row)| entry(index, row, revision, &submit, palette)),
                )
                .into_any_element(),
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
        .gap_3()
        .pt_8()
        .pb_8()
        .overflow_y_scroll()
        .child(div().pb_4().child(desk::page_title(
            "Workspaces · Directory catalog",
            "Workspaces",
            palette,
        )))
        .child(body)
        .into_any_element()
}

fn entry(
    index: usize,
    row: &ui::DisplayRow,
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
) -> AnyElement {
    let title = crate::view::safe_text(&row.title);
    let path = directory(row).filter(|path| *path != title);
    let open = row.session_id.clone().map(|session_id| {
        let action = submit.clone();
        revision.map(|revision| {
            Rc::new(move || {
                action(Intent::SelectSession {
                    revision,
                    session_id: session_id.clone(),
                })
            }) as Rc<dyn Fn()>
        })
    });
    let content = div()
        .flex()
        .items_center()
        .gap_4()
        .w_full()
        .px(px(24.))
        .py(px(14.))
        .border_t_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(15.))
                        .line_height(px(22.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(palette.ink))
                        .child(title.clone()),
                )
                .when_some(path, |column, path| {
                    column.child(
                        div()
                            .font_family(MONO)
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(path),
                    )
                }),
        )
        .when(open.is_some(), |row| {
            row.child(
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.current_ink))
                    .child("Open Session →"),
            )
        });
    let id = format!("workspace-session-{index}");
    match open {
        Some(Some(activate)) => super::action_button_with_body(
            id,
            content,
            format!("Open Session: {title}"),
            None,
            activate,
        )
        .p_0()
        .rounded_none()
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .into_any_element(),
        Some(None) => super::disabled_button(id, "", format!("Open Session: {title}"))
            .p_0()
            .child(content)
            .into_any_element(),
        None => content.into_any_element(),
    }
}
