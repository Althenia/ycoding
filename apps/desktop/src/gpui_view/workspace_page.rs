use std::rc::Rc;

use gpui::{AnyElement, App, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px, rgb};

use super::{
    desk::{self, MONO, Status},
    project_page::message,
};
use crate::{
    presentation::ShellPalette,
    ui::{self, DisplayValue, Intent, Read},
};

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

/// The Workspaces page: the registered directories beside the selected one's detail, which
/// lists every reported directory of the same project as its working copies.
#[derive(IntoElement)]
pub(super) struct Catalog {
    pub(super) state: ui::State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: ShellPalette,
}

impl RenderOnce for Catalog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            state,
            submit,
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
                    Some((rows, revision)) => {
                        catalog(rows, revision, &submit, palette, window, cx).into_any_element()
                    }
                }
            }
        };
        shell(body, palette)
    }
}

fn shell(body: AnyElement, palette: ShellPalette) -> AnyElement {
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

fn catalog(
    rows: &[ui::DisplayRow],
    revision: Option<u64>,
    submit: &Rc<dyn Fn(Intent)>,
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
    let roots = rows
        .iter()
        .filter_map(|row| field_text(row, "worktree"))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let entries = rows.iter().enumerate().map(|(index, row)| {
        let selected = index == list.selected;
        let title = crate::view::safe_text(&row.title);
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .font_weight(FontWeight::NORMAL)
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
                            .text_size(px(15.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(palette.ink))
                            .child(title.clone()),
                    )
                    .children(availability(row, palette)),
            )
            .children(directory(row).map(|path| {
                div()
                    .truncate()
                    .font_family(MONO)
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(path)
            }))
            .children(sessions(row).map(|count| {
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(count)
            }));
        super::action_button_with_context(
            format!("workspace-row-{index}"),
            body,
            format!("Workspace {title}"),
            Some(selected),
            list.select(index),
        )
        .track_focus(&list.focus[index])
        .w_full()
        .px(px(24.))
        .py(px(12.))
        .rounded_none()
        .border_t_1()
        .border_color(rgb(palette.divider))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .when(selected, |row| {
            row.bg(rgb(palette.selected))
                .pl(px(21.))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
    });
    let list_column = div()
        .flex()
        .flex_col()
        .min_w_0()
        .bg(rgb(palette.chrome))
        .border_r_1()
        .border_color(rgb(palette.divider))
        .id("workspace-register")
        .role(Role::List)
        .aria_label("Registered workspaces")
        .w(px(292.))
        .flex_none()
        .overflow_hidden()
        .on_key_down(list.on_key())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(24.))
                .py(px(12.))
                .bg(rgb(palette.chrome))
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .text_color(rgb(palette.tertiary_ink))
                .child(format!("WORKSPACES ({})", rows.len()))
                .child(match roots {
                    1 => "1 root".to_owned(),
                    count => format!("{count} roots"),
                }),
        )
        .children(entries);
    div()
        .flex()
        .items_start()
        .gap_6()
        .child(list_column)
        .child(detail(rows, list.selected, revision, submit, palette))
}

fn detail(
    rows: &[ui::DisplayRow],
    index: usize,
    revision: Option<u64>,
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
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(format!("branch {branch}"))
                        }))
                        .children(field_text(row, "owner").map(|owner| {
                            div()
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
