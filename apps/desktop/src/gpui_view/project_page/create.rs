use std::{cell::RefCell, rc::Rc};

use gpui::{App, Div, Entity, Role, SharedString, Stateful, Window, div, prelude::*, px, rgb};

use super::{ProjectScreenTarget, create_intent, is_project_participant};
use crate::gpui_view::desk::{self, Tone};
use crate::gpui_view::usage_page::hinted_field;
use crate::presentation::ShellPalette;
use crate::ui::{self, Intent};

const NEW_SESSION: &str = "New Session";
const CHOICE_LIMIT: usize = 8;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Menu {
    Workspace,
    Master,
}

struct Choice {
    key: String,
    label: String,
    value: Option<String>,
}

pub(super) fn create_form(
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
    creating: &Entity<bool>,
    (active_target, view_mode): (Entity<Option<ProjectScreenTarget>>, Entity<Option<bool>>),
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let key = "projects-create".to_owned();
    let texts = window.use_keyed_state(SharedString::from(key.clone()), cx, |_, _| {
        [(); 3].map(|()| Rc::new(RefCell::new(String::new())))
    });
    let texts = texts.read(cx).clone();
    let error_state =
        window.use_keyed_state(SharedString::from(format!("{key}-error")), cx, |_, _| {
            Option::<String>::None
        });
    let menu = window.use_keyed_state(SharedString::from(format!("{key}-menu")), cx, |_, _| {
        Option::<Menu>::None
    });
    let workspace = window.use_keyed_state(
        SharedString::from(format!("{key}-workspace")),
        cx,
        |_, _| Option::<Option<String>>::None,
    );
    let master = window.use_keyed_state(SharedString::from(format!("{key}-master")), cx, |_, _| {
        Option::<String>::None
    });
    let sent = window.use_keyed_state(SharedString::from(format!("{key}-sent")), cx, |_, _| {
        Option::<ui::Settled>::None
    });
    let now = state.project_changes.of(&ui::ProjectRequest::Create);
    let reply = sent
        .read(cx)
        .map(|before| now.reply_since(before, state.project_busy));
    if reply == Some(ui::Reply::Refused) {
        sent.update(cx, |slot, _| *slot = None);
    }
    if reply == Some(ui::Reply::Saved) {
        sent.update(cx, |slot, _| *slot = None);
        texts.iter().for_each(|text| text.borrow_mut().clear());
        view_mode.update(cx, |slot, _| *slot = Some(false));
        active_target.update(cx, |slot, _| *slot = Some(ProjectScreenTarget::Home));
        creating.update(cx, |open, cx| {
            *open = false;
            cx.notify();
        });
    }
    let error = error_state.read(cx).clone();
    let shown_menu = *menu.read(cx);

    let directories = crate::view::displayable(&state.chat.directories, &state.connection)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let chosen_directory = match workspace.read(cx) {
        Some(choice) => choice.clone(),
        None => directories.first().map(|directory| directory.path.clone()),
    };
    let sessions: Vec<&ui::SessionRow> =
        crate::view::displayable_at(&state.sessions, &state.connection)
            .map(|(page, _)| page.items.iter())
            .into_iter()
            .flatten()
            .filter(|row| {
                !row.archived
                    && !row.removed
                    && row.ordinary
                    && row.parent_id.is_none()
                    && !in_any_project(state, &row.id)
                    && chosen_directory
                        .as_deref()
                        .is_none_or(|directory| row.directory.as_deref() == Some(directory))
            })
            .take(CHOICE_LIMIT)
            .collect();
    let chosen_master = master
        .read(cx)
        .as_deref()
        .and_then(|id| sessions.iter().find(|row| row.id == id))
        .map(|row| (row.id.clone(), session_name(row), row.directory.clone()));

    let workspace_label = chosen_directory.as_deref().map_or_else(
        || "Other folder".to_owned(),
        |path| {
            directories
                .iter()
                .find(|directory| directory.path == path)
                .map_or_else(
                    || crate::view::safe_text(path),
                    |directory| crate::view::safe_text(&directory.name),
                )
        },
    );
    let master_label = chosen_master
        .as_ref()
        .map_or_else(|| NEW_SESSION.to_owned(), |(_, name, _)| name.clone());

    let text_field = |slug: &'static str,
                      label: &'static str,
                      words: (&'static str, &'static str),
                      index: usize,
                      window: &mut Window,
                      cx: &mut App| {
        div()
            .id(format!("projects-create-{slug}"))
            .debug_selector(move || format!("projects-create-{slug}"))
            .child(hinted_field(
                format!("{key}-{slug}"),
                label,
                words,
                580.,
                texts[index].clone(),
                None,
                window,
                cx,
            ))
    };
    let name_field = text_field(
        "name",
        "Project name",
        ("Name", "Project name"),
        0,
        window,
        cx,
    );
    let outcome_field = text_field(
        "outcome",
        "Project outcome (optional)",
        ("Outcome", "What should the team deliver?"),
        2,
        window,
        cx,
    );
    let typed_directory = chosen_directory
        .is_none()
        .then(|| text_field("directory", "Directory", ("Directory", ""), 1, window, cx));

    let workspace_choices = directories
        .iter()
        .take(CHOICE_LIMIT)
        .enumerate()
        .map(|(index, directory)| Choice {
            key: index.to_string(),
            label: crate::view::safe_text(&directory.name),
            value: Some(directory.path.clone()),
        })
        .chain(std::iter::once(Choice {
            key: "other".into(),
            label: "Other folder".into(),
            value: None,
        }))
        .collect();
    let master_choices = std::iter::once(Choice {
        key: "new".into(),
        label: NEW_SESSION.into(),
        value: None,
    })
    .chain(sessions.iter().map(|row| Choice {
        key: row.id.clone(),
        label: session_name(row),
        value: Some(row.id.clone()),
    }))
    .collect();

    let workspace_row = picker(
        "workspace",
        "Workspace",
        &workspace_label,
        Menu::Workspace,
        shown_menu,
        &menu,
        workspace_choices,
        {
            let workspace = workspace.clone();
            let master = master.clone();
            Rc::new(move |value: Option<String>, cx: &mut App| {
                master.update(cx, |slot, _| *slot = None);
                workspace.update(cx, |slot, cx| {
                    *slot = Some(value);
                    cx.notify();
                });
            })
        },
        palette,
    );
    let master_row = picker(
        "master",
        "Master session",
        &master_label,
        Menu::Master,
        shown_menu,
        &menu,
        master_choices,
        {
            let master = master.clone();
            Rc::new(move |value: Option<String>, cx: &mut App| {
                master.update(cx, |slot, cx| {
                    *slot = value;
                    cx.notify();
                });
            })
        },
        palette,
    );

    let connected_revision = state.connection.revision();
    let busy = state.project_busy;
    let catalog_stale = state.project_home.catalog_error.is_some();
    let editable = connected_revision.filter(|_| !busy && !catalog_stale);
    let create = {
        let submit = submit.clone();
        let texts = texts.clone();
        let error_state = error_state.clone();
        desk::pill_with_context(
            "projects-create".into(),
            "Create project",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                let [name, typed, outcome] = texts.each_ref().map(|text| text.borrow().clone());
                let blocked = if busy {
                    Some("Wait for the current Project change to finish.")
                } else if catalog_stale {
                    Some("Refresh Projects before creating a new Project.")
                } else {
                    None
                };
                let master_id = chosen_master.as_ref().map(|(id, _, _)| id.as_str());
                let directory = chosen_master
                    .as_ref()
                    .and_then(|(_, _, directory)| directory.clone())
                    .or_else(|| chosen_directory.clone())
                    .unwrap_or(typed);
                let intent = match blocked {
                    Some(message) => Err(message),
                    None => create_intent(editable, &name, &directory, &outcome, master_id),
                };
                let intent = match intent {
                    Ok(intent) => intent,
                    Err(message) => {
                        error_state.update(cx, |slot, cx| {
                            *slot = Some(message.to_owned());
                            cx.notify();
                        });
                        return;
                    }
                };
                error_state.update(cx, |slot, _| *slot = None);
                sent.update(cx, |slot, _| *slot = Some(now));
                submit(intent);
            }),
        )
        .when(editable.is_none(), |button| button.opacity(0.55))
    };
    let create = if connected_revision.is_none() {
        crate::gpui_view::disabled_button(
            "projects-create".into(),
            "Create project",
            "Create project".into(),
        )
        .opacity(0.55)
    } else {
        create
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
    div()
        .debug_selector(|| "projects-create-form".into())
        .id("projects-create-form")
        .role(Role::Group)
        .aria_label("New project")
        .flex()
        .flex_col()
        .gap_4()
        .w_full()
        .max_w(px(580.))
        .child(name_field)
        .child(outcome_field)
        .child(workspace_row)
        .children(typed_directory)
        .child(master_row)
        .when_some(error, |form, text| {
            form.child(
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

type Pick = Rc<dyn Fn(Option<String>, &mut App)>;

#[allow(clippy::too_many_arguments)]
fn picker(
    slug: &'static str,
    label: &'static str,
    value: &str,
    which: Menu,
    shown: Option<Menu>,
    menu: &Entity<Option<Menu>>,
    choices: Vec<Choice>,
    pick: Pick,
    palette: ShellPalette,
) -> Div {
    let open = shown == Some(which);
    let toggle = menu.clone();
    let button = desk::pill_with_context(
        format!("projects-create-{slug}-menu"),
        &format!("{value} \u{25be}"),
        Tone::Quiet,
        32.,
        palette,
        Rc::new(move |cx| {
            toggle.update(cx, |slot, cx| {
                *slot = (*slot != Some(which)).then_some(which);
                cx.notify();
            });
        }),
    )
    .aria_label(format!("{label}: {value}"))
    .aria_expanded(open);
    let list = open.then(|| {
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .pb_2()
            .children(choices.into_iter().map(|choice| {
                let close = menu.clone();
                let pick = pick.clone();
                desk::pill_with_context(
                    format!("projects-create-{slug}-{}", choice.key),
                    &choice.label,
                    Tone::Quiet,
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        close.update(cx, |slot, _| *slot = None);
                        pick(choice.value.clone(), cx);
                    }),
                )
            }))
    });
    div()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .py(px(10.))
                .child(div().text_color(rgb(palette.ink)).child(label))
                .child(button),
        )
        .children(list)
}

fn session_name(row: &ui::SessionRow) -> String {
    if row.title.trim().is_empty() {
        crate::view::safe_text(&row.id)
    } else {
        crate::view::safe_text(&row.title)
    }
}

fn in_any_project(state: &ui::State, session_id: &str) -> bool {
    crate::view::displayable_at(&state.projects, &state.connection).is_some_and(|(groups, _)| {
        groups
            .iter()
            .any(|group| is_project_participant(group, session_id))
    })
}
