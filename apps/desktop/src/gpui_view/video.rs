use super::{SceneProbe, TranscriptUi, action_button, desk};
use crate::{
    gpui_host::shell,
    presentation::{ShellPalette, tokens},
    ui::{self, Intent},
    video::{Card, Command, Control, Owner, Status},
};
use gpui::{Div, FontWeight, Role, canvas, div, prelude::*, px, rgb};
use std::{
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

struct Mounted {
    owner: Owner,
    token: u64,
    submit: Rc<dyn Fn(Intent)>,
    active: std::cell::Cell<bool>,
}

impl Mounted {
    fn stop(&self) {
        if self.active.replace(false) {
            (self.submit)(Intent::Video(Command::Leave(
                self.owner.clone(),
                self.token,
            )));
        }
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.stop();
    }
}

fn visibility(owner: Owner, submit: Rc<dyn Fn(Intent)>) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            if !(window.is_visible() || crate::gpui_host::offscreen_fixture(cx))
                || !bounds.intersects(&window.content_mask().bounds)
            {
                return;
            }
            window.with_global_id("video-owner".into(), |id, window| {
                window.with_element_state(
                    id,
                    |old: Option<(Rc<Mounted>, gpui::Subscription)>, window| {
                        if let Some(previous) = old
                            && previous.0.owner == owner
                            && previous.0.active.get()
                        {
                            return ((), previous);
                        }
                        static NEXT: AtomicU64 = AtomicU64::new(1);
                        let token = NEXT.fetch_add(1, Ordering::Relaxed);
                        let watch = Rc::new(Mounted {
                            owner: owner.clone(),
                            token,
                            submit: submit.clone(),
                            active: std::cell::Cell::new(true),
                        });
                        let current = watch.clone();
                        let observer = window.observe_window_visibility(move |visible, _, cx| {
                            if !visible.is_visible() && !crate::gpui_host::offscreen_fixture(cx) {
                                current.stop();
                            }
                        });
                        let alive = Rc::downgrade(&watch);
                        cx.defer(move |_| {
                            if alive.upgrade().is_some_and(|watch| watch.active.get()) {
                                submit(Intent::Video(Command::Watch(owner, token)));
                            }
                        });
                        ((), (watch, observer))
                    },
                );
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

fn lineage(state: &ui::State, card: &Card) -> Option<String> {
    let messages = crate::view::visible(&state.chat.transcript, state.connection.revision())?;
    let mut position = None;
    let mut parent = None;
    let mut count = 0;
    for part in messages.iter().flat_map(|row| &row.parts) {
        if let ui::MessagePart::Video(other) = part {
            count += 1;
            if other.job.id == card.job.id {
                position = Some(count);
            }
            if card.job.parent.as_ref() == Some(&other.job.id) {
                parent = Some(count);
            }
        }
    }
    let position = position?;
    match parent {
        Some(from) => Some(format!("Clip {position} · Based on clip {from}")),
        None if card.job.parent.is_some() => {
            Some(format!("Clip {position} · Based on an earlier clip"))
        }
        None if count > 1 => Some(format!("Clip {position}")),
        _ => None,
    }
}

pub(super) fn row(
    state: &ui::State,
    message: &ui::Message,
    card: &Card,
    interaction: &TranscriptUi,
    palette: ShellPalette,
    submit: &Rc<dyn Fn(Intent)>,
) -> gpui::Stateful<Div> {
    let key = format!(
        "generated-video-{}-{}-{}",
        message.id, card.tool, card.index
    );
    let owner = Owner::for_message(state, &message.id, &card.job.id);
    let prepared = owner.as_ref().and_then(|owner| owner.prepared(state));
    let job = prepared.map_or(&card.job, |p| &p.job);
    let tone = match job.stage {
        Status::Completed => desk::Status::Done,
        Status::Cancelled => desk::Status::Quiet,
        Status::Failed => desk::Status::Failed,
        Status::Paused | Status::Interrupted | Status::Uncertain => desk::Status::Waiting,
        _ => desk::Status::Running,
    };
    let details = job.details();
    let mut body = desk::sheet_card(palette)
        .w_full()
        .max_w(px(560.))
        .flex_none()
        .p_3()
        .gap_2()
        .text_color(rgb(palette.secondary_ink))
        .text_size(px(tokens::BODY.size))
        .line_height(px(tokens::BODY.line))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .min_h(px(tokens::CONTROL_SMALL))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(job.title()),
                )
                .child(
                    desk::status_label(&job.stage_label(), tone, palette)
                        .id(format!("{key}-stage"))
                        .role(Role::Status),
                ),
        )
        .children(lineage(state, card))
        .child(div().child(job.settings()))
        .when(!details.is_empty(), |body| body.child(div().child(details)));
    let mut controls = Vec::new();
    let button = |part: &str, text: &str, label: &str, command: Command| {
        let submit = submit.clone();
        shell::text_action(
            action_button(
                format!("{key}-{part}"),
                text.into(),
                label.into(),
                None,
                Rc::new(move || submit(Intent::Video(command.clone()))),
            ),
            palette,
        )
    };
    if let Some(owner) = owner {
        body = body.child(visibility(owner.clone(), submit.clone()));
        if let Some(held) = prepared {
            let selection = held.selection();
            let draft = |action| Command::Draft(selection.clone(), action);
            if let Some(error) = held.error {
                body = body.child(
                    div()
                        .id(format!("{key}-error"))
                        .role(Role::Alert)
                        .text_color(rgb(palette.danger_ink))
                        .child(error),
                );
                controls.push(button(
                    "refresh",
                    "Refresh",
                    "Refresh video status",
                    Command::Refresh(owner, held.token),
                ));
            } else if held
                .source
                .as_ref()
                .is_some_and(|source| source.current(state))
            {
                let player = interaction
                    .video
                    .as_ref()
                    .filter(|(playing, _)| *playing == selection);
                let slot = div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(px(240.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .overflow_hidden()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .bg(rgb(palette.recess));
                if let Some((_, native)) = player {
                    body = body.child(
                        slot.scene_probe(&format!("{key}-player"))
                            .child(native.clone().into_element().tab_stop(true)),
                    );
                    controls.push(button(
                        "stop",
                        "Close player",
                        "Stop playback and return to the poster",
                        Command::StopPlayback(selection.clone()),
                    ));
                } else {
                    let image = held
                        .poster
                        .as_deref()
                        .zip(held.job.poster.as_ref())
                        .and_then(|(data, poster)| {
                            interaction.managed_image(&poster.digest, "image/jpeg", data)
                        });
                    let preview = match image {
                        Some(image) => gpui::img(image)
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain)
                            .with_fallback(|| div().child("Poster unavailable").into_any_element())
                            .into_any_element(),
                        None => div().child("Poster unavailable").into_any_element(),
                    };
                    body = body.child(slot.scene_probe(&format!("{key}-poster")).child(preview));
                    controls.push(
                        button(
                            "play",
                            "Play",
                            "Play video with native audio and seek controls",
                            Command::Play(selection.clone()),
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    );
                }
                if !held.saving {
                    controls.push(button(
                        "save",
                        "Save original",
                        "Save the original MP4 to this Mac",
                        Command::Download(selection.clone()),
                    ));
                }
                if selection.draft(state, Control::Edit).is_some() {
                    controls.push(button(
                        "edit",
                        "Edit",
                        "Add this clip to the draft for editing",
                        draft(Control::Edit),
                    ));
                    controls.push(button(
                        "extend",
                        "Extend",
                        "Add this clip to the draft for extension",
                        draft(Control::Extend),
                    ));
                }
                controls.push(button(
                    "export",
                    "Save in project",
                    "Draft a save request for the original in this project",
                    draft(Control::Save),
                ));
                if let Some(notice) = held.notice {
                    body = body.child(
                        div()
                            .id(format!("{key}-notice"))
                            .role(Role::Status)
                            .child(notice),
                    );
                }
            } else if job.stage == Status::Completed {
                body = body.child(placeholder(palette));
            } else {
                if job.stage.active() {
                    controls.push(button(
                        "cancel",
                        "Cancel video",
                        "Draft a cancellation for this video job",
                        draft(Control::Cancel),
                    ));
                }
                if selection.draft(state, Control::Resume).is_some() {
                    controls.push(button(
                        "resume",
                        "Resume",
                        "Draft a request to resume this job",
                        draft(Control::Resume),
                    ));
                }
                controls.push(button(
                    "status",
                    "Check status",
                    "Draft a status request for this video job",
                    draft(Control::Status),
                ));
            }
        } else if job.stage == Status::Completed {
            body = body.child(placeholder(palette));
        }
        body = body.child(super::media_actions(controls));
    } else {
        body = body.child("Video controls unavailable until the Session reconnects.");
    }
    body.scene_probe(&key)
        .debug_selector(|| key.clone())
        .id(key)
        .role(Role::Group)
        .aria_label(job.summary())
}

fn placeholder(palette: ShellPalette) -> Div {
    div()
        .flex_none()
        .w_full()
        .h(px(240.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_CONTROL))
        .bg(rgb(palette.recess))
        .child("Loading video preview…")
}
