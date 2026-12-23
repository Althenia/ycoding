use std::{cell::RefCell, rc::Rc};

use gpui::{AnyElement, App, Entity, Role, SharedString, Window, div, prelude::*, px, rgb};

use super::{ProjectScreenTarget, concurrency_intent, project_settings_from_workspace};
use crate::gpui_view::desk::{self, Tone};
use crate::gpui_view::usage_page::field;
use crate::presentation::ShellPalette;
use crate::project_notify::{Scope, Store};
use crate::ui::{self, Intent};

const INVALID_LIMIT: &str = "Enter a whole number of 1 or more, or leave it empty for no limit.";

#[derive(Debug, Eq, PartialEq)]
enum Done {
    Leave,
    Save(Option<u64>),
    Invalid,
}

fn done_step(current: Option<u64>, raw: &str) -> Done {
    let raw = raw.trim();
    let typed = if raw.is_empty() {
        None
    } else {
        match raw.parse::<u64>() {
            Ok(limit) if limit > 0 => Some(limit),
            _ => return Done::Invalid,
        }
    };
    if typed == current {
        Done::Leave
    } else {
        Done::Save(typed)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn panel(
    state: &ui::State,
    project: &ui::ProjectGroup,
    change: Option<u64>,
    active_target: &Entity<Option<ProjectScreenTarget>>,
    submit: &Rc<dyn Fn(Intent)>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let settings = project_settings_from_workspace(state, &project.id);
    let current = settings.concurrency;
    let key = format!("project-v3-settings-{}", project.id);
    let leaving =
        window.use_keyed_state(SharedString::from(format!("{key}-leaving")), cx, |_, _| {
            Option::<(ui::Settled, Option<u64>)>::None
        });
    let error = window.use_keyed_state(SharedString::from(format!("{key}-error")), cx, |_, _| {
        Option::<&'static str>::None
    });
    let now = state
        .project_changes
        .of(&ui::ProjectRequest::Update(project.id.clone()));
    if let Some((before, target)) = *leaving.read(cx) {
        let reply = now.reply_since(before, state.project_busy);
        let shown = !state.project_busy && current == target;
        if reply == ui::Reply::Saved || shown {
            leaving.update(cx, |slot, _| *slot = None);
            active_target.update(cx, |slot, cx| {
                *slot = Some(ProjectScreenTarget::Home);
                cx.notify();
            });
        } else if reply == ui::Reply::Refused {
            leaving.update(cx, |slot, _| *slot = None);
        }
    }
    let editable = settings.loaded && !state.project_busy;
    let text = window.use_keyed_state(
        SharedString::from(format!("{key}-{}-{current:?}", project.revision)),
        cx,
        |_, _| {
            Rc::new(RefCell::new(
                current.map_or_else(String::new, |limit| limit.to_string()),
            ))
        },
    );
    let text = text.read(cx).clone();
    let limit = if settings.loaded {
        let enter = {
            let submit = submit.clone();
            let project = project.id.clone();
            Rc::new(move |raw: String| {
                if editable
                    && matches!(done_step(current, &raw), Done::Save(_))
                    && let Some(intent) = concurrency_intent(change, &project, &raw)
                {
                    submit(intent);
                }
            }) as Rc<dyn Fn(String)>
        };
        field(
            format!("{key}-limit-{}-{current:?}", project.revision),
            "Concurrent members",
            580.,
            text.clone(),
            Some(enter),
            window,
            cx,
        )
    } else {
        value_row(
            "Concurrent members",
            "Project settings not read".into(),
            palette,
        )
    };
    let members = {
        let active = active_target.clone();
        desk::pill_with_context(
            "project-v3-settings-members".into(),
            "Project members",
            Tone::Quiet,
            32.,
            palette,
            Rc::new(move |cx| {
                active.update(cx, |slot, cx| {
                    *slot = Some(ProjectScreenTarget::Members);
                    cx.notify();
                })
            }),
        )
    };
    let done = {
        let submit = submit.clone();
        let project = project.id.clone();
        let active = active_target.clone();
        let error = error.clone();
        let leaving = leaving.clone();
        let loaded = settings.loaded;
        desk::pill_with_context(
            "project-v3-done".into(),
            "Done",
            Tone::Primary,
            32.,
            palette,
            Rc::new(move |cx| {
                let raw = text.borrow().clone();
                let step = if loaded {
                    done_step(current, &raw)
                } else {
                    Done::Leave
                };
                error.update(cx, |slot, cx| {
                    *slot = (step == Done::Invalid).then_some(INVALID_LIMIT);
                    cx.notify();
                });
                match step {
                    Done::Leave => active.update(cx, |slot, cx| {
                        *slot = Some(ProjectScreenTarget::Home);
                        cx.notify();
                    }),
                    Done::Save(target) if editable => {
                        if let Some(intent) = concurrency_intent(change, &project, &raw) {
                            leaving.update(cx, |slot, _| *slot = Some((now, target)));
                            submit(intent);
                        }
                    }
                    Done::Save(_) | Done::Invalid => {}
                }
            }),
        )
    };
    let done = if change.is_none() && settings.loaded {
        crate::gpui_view::disabled_button("project-v3-done".into(), "Done", "Done".into())
            .opacity(0.55)
    } else {
        done
    };
    let alert = (*error.read(cx)).map(str::to_owned);
    let notify = notify(project, palette, window, cx);
    div()
        .flex()
        .flex_col()
        .gap_4()
        .w_full()
        .child(limit)
        .child(notify)
        .child(div().flex().gap_2().child(members).child(done))
        .when_some(alert, |page, text| {
            page.child(
                div()
                    .id("project-v3-settings-alert")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(text),
            )
        })
        .into_any_element()
}

const NOTIFY_HINT: &str = "Applies on this Mac to this project's notifications and sounds. Waiting approvals and questions stay visible in the app.";

fn notify(
    project: &ui::ProjectGroup,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = format!("project-v3-notify-{}", project.id);
    let open = window.use_keyed_state(SharedString::from(format!("{key}-open")), cx, |_, _| false);
    let failure =
        window.use_keyed_state(SharedString::from(format!("{key}-failure")), cx, |_, _| {
            Option::<&'static str>::None
        });
    let Some(store) = cx.try_global::<Store>() else {
        return value_row("Notify", "Notification store not open".into(), palette);
    };
    let scope = store.scope(&project.id);
    let chosen = store.selects(&project.id, &project.master.session_id);
    let unreadable = store.notice();
    let shown = *open.read(cx);
    let failed = (*failure.read(cx)).or(unreadable);
    let toggle = open.clone();
    let button = desk::pill_with_context(
        "project-v3-notify".into(),
        &format!("{} \u{25be}", scope.label()),
        Tone::Quiet,
        32.,
        palette,
        Rc::new(move |cx| {
            toggle.update(cx, |slot, cx| {
                *slot = !*slot;
                cx.notify();
            })
        }),
    )
    .aria_label(format!("Notify: {}", scope.label()))
    .aria_expanded(shown);
    let options = shown.then(|| {
        div().flex().flex_col().items_end().gap_1().pb_2().children(
            Scope::ALL.into_iter().enumerate().map(|(index, option)| {
                let project = project.clone();
                let close = open.clone();
                let failure = failure.clone();
                desk::pill_with_context(
                    format!("project-v3-notify-{index}"),
                    option.label(),
                    Tone::Quiet,
                    28.,
                    palette,
                    Rc::new(move |cx| {
                        let saved = cx.global_mut::<Store>().set_scope(&project, option);
                        failure.update(cx, |slot, _| *slot = saved.err());
                        close.update(cx, |slot, _| *slot = false);
                        cx.refresh_windows();
                    }),
                )
            }),
        )
    });
    let master = (scope == Scope::Selected).then(|| {
        let title = if project.master.title.trim().is_empty() {
            crate::view::safe_text(&project.master.session_id)
        } else {
            crate::view::safe_text(&project.master.title)
        };
        let project = project.clone();
        let failure = failure.clone();
        div().flex().child(
            desk::pill_with_context(
                "project-v3-notify-master".into(),
                &format!("{} {title}", if chosen { "\u{2713}" } else { "\u{25cb}" }),
                Tone::Quiet,
                28.,
                palette,
                Rc::new(move |cx| {
                    let saved = cx.global_mut::<Store>().toggle_master(&project);
                    failure.update(cx, |slot, _| *slot = saved.err());
                    cx.refresh_windows();
                }),
            )
            .aria_label(format!(
                "{title}: {}",
                if chosen { "selected" } else { "not selected" }
            )),
        )
    });
    div()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .pb_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .py(px(10.))
                .child(div().text_color(rgb(palette.ink)).child("Notify"))
                .child(button),
        )
        .children(options)
        .children(master)
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(NOTIFY_HINT),
        )
        .when_some(failed, |row, text| {
            row.child(
                div()
                    .id("project-v3-notify-alert")
                    .role(Role::Alert)
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(text),
            )
        })
        .into_any_element()
}

fn value_row(label: &'static str, value: String, palette: ShellPalette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .py(px(14.))
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(div().text_color(rgb(palette.ink)).child(label))
        .child(div().text_color(rgb(palette.secondary_ink)).child(value))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Done, done_step};

    #[test]
    fn done_saves_only_a_changed_valid_member_limit() {
        assert_eq!(done_step(Some(4), " 4 "), Done::Leave);
        assert_eq!(done_step(Some(4), "6"), Done::Save(Some(6)));
        assert_eq!(done_step(Some(4), ""), Done::Save(None));
        assert_eq!(done_step(None, ""), Done::Leave);
        assert_eq!(done_step(Some(4), "0"), Done::Invalid);
        assert_eq!(done_step(Some(4), "many"), Done::Invalid);
    }
}
