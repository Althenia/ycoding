use std::{cell::RefCell, rc::Rc};

use gpui::{AnyElement, App, Entity, SharedString, Window, div, prelude::*, px, rgb};

use super::eligible_attach_sessions;
use crate::gpui_view::desk::{self, Tone};
use crate::gpui_view::usage_page::field;
use crate::presentation::ShellPalette;
use crate::ui::{self, Intent};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Adding {
    Existing,
    New,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_panel(
    state: &ui::State,
    project: &ui::ProjectGroup,
    change: Option<u64>,
    adding: &Entity<Option<Adding>>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let sent = window.use_keyed_state(
        SharedString::from(format!("project-v3-sent-{}", project.id)),
        cx,
        |_, _| Option::<ui::Settled>::None,
    );
    let now = state
        .project_changes
        .of(&ui::ProjectRequest::Add(project.id.clone()));
    let reply = sent
        .read(cx)
        .map(|before| now.reply_since(before, state.project_busy));
    if reply == Some(ui::Reply::Refused) {
        sent.update(cx, |slot, _| *slot = None);
    }
    if reply == Some(ui::Reply::Saved) {
        sent.update(cx, |slot, _| *slot = None);
        adding.update(cx, |slot, cx| {
            *slot = None;
            cx.notify();
        });
    }
    let which = (*adding.read(cx))?;
    let panel = div().flex().flex_col().gap_2().max_w(px(580.));
    let waiting = state
        .project_busy
        .then_some("Wait for the current Project change to finish.");
    Some(match which {
        Adding::Existing => {
            let eligible = eligible_attach_sessions(state, project);
            let empty = eligible.is_empty();
            panel
                .children(eligible.into_iter().take(8).map(|row| {
                    let send = submit.clone();
                    let sent = sent.clone();
                    let project = project.id.clone();
                    let session_id = row.id.clone();
                    let title = if row.title.trim().is_empty() {
                        crate::view::safe_text(&row.id)
                    } else {
                        crate::view::safe_text(&row.title)
                    };
                    let id = format!("project-v3-attach-{}", row.id);
                    let attach = match change {
                        Some(revision) => desk::pill_with_context(
                            id,
                            "Attach",
                            Tone::Quiet,
                            28.,
                            palette,
                            Rc::new(move |cx| {
                                sent.update(cx, |slot, _| *slot = Some(now));
                                send(Intent::ChangeMember {
                                    revision,
                                    change: ui::MemberChange::Attach {
                                        project: project.clone(),
                                        session_id: session_id.clone(),
                                    },
                                });
                            }),
                        ),
                        None => crate::gpui_view::disabled_button(id, "Attach", "Attach".into())
                            .opacity(0.55),
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .py_1()
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .child(div().min_w_0().text_color(rgb(palette.ink)).child(title))
                        .child(attach)
                }))
                .when(empty, |panel| {
                    panel.child("No other Session is available to attach.")
                })
                .children(waiting)
                .into_any_element()
        }
        Adding::New => {
            let key = format!("project-v3-new-{}", project.id);
            let texts = window.use_keyed_state(SharedString::from(key.clone()), cx, |_, _| {
                [project.master.directory.clone(), String::new()]
                    .map(|text| Rc::new(RefCell::new(text)))
            });
            let [directory, title] = texts.read(cx).clone();
            let directory_field = field(
                format!("{key}-directory"),
                "Directory",
                580.,
                directory.clone(),
                None,
                window,
                cx,
            );
            let title_field = field(
                format!("{key}-title"),
                "Session title (optional)",
                580.,
                title.clone(),
                None,
                window,
                cx,
            );
            let send = submit.clone();
            let project_id = project.id.clone();
            let project_revision = project.revision;
            let create = match change {
                Some(revision) => desk::pill_with_context(
                    "project-v3-create-member".into(),
                    "Create member",
                    Tone::Primary,
                    32.,
                    palette,
                    Rc::new(move |cx| {
                        let directory = directory.borrow().trim().to_owned();
                        if directory.is_empty() {
                            return;
                        }
                        let title = title.borrow().trim().to_owned();
                        sent.update(cx, |slot, _| *slot = Some(now));
                        send(Intent::ChangeMember {
                            revision,
                            change: ui::MemberChange::New {
                                project: project_id.clone(),
                                project_revision,
                                directory,
                                title: (!title.is_empty()).then_some(title),
                            },
                        });
                    }),
                ),
                None => crate::gpui_view::disabled_button(
                    "project-v3-create-member".into(),
                    "Create member",
                    "Create member".into(),
                )
                .opacity(0.55),
            };
            panel
                .child(directory_field)
                .child(title_field)
                .child(div().flex().child(create))
                .children(waiting)
                .into_any_element()
        }
    })
}
