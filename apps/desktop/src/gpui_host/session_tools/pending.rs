use super::*;
use crate::ui::{PendingDelivery, PendingInput, PendingInputAction};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum QueueState<'a> {
    Loading,
    Failed(&'a str),
    Offline,
    Empty,
    Ready {
        items: &'a [PendingInput],
        actionable_revision: Option<u64>,
    },
}

pub(super) fn queue_state<'a>(state: &'a State) -> QueueState<'a> {
    match &state.chat.pending_inputs {
        Read::Loading => QueueState::Loading,
        Read::Failed(error) => QueueState::Failed(error.as_str()),
        Read::Unavailable => match state.connection.phase {
            ui::ConnectionPhase::Reconnecting
            | ui::ConnectionPhase::Idle
            | ui::ConnectionPhase::Failed(_) => QueueState::Offline,
            _ => QueueState::Empty,
        },
        Read::Ready(_) => {
            let Some((items, actionable_revision)) =
                view::displayable_at(&state.chat.pending_inputs, &state.connection)
            else {
                return QueueState::Offline;
            };
            if items.is_empty() {
                QueueState::Empty
            } else {
                QueueState::Ready {
                    items,
                    actionable_revision,
                }
            }
        }
    }
}

pub(super) fn current(state: &State, item: &PendingInput) -> bool {
    matches!(queue_state(state), QueueState::Ready { items, actionable_revision: Some(_) } if items.contains(item))
}

pub(super) fn can_promote(item: &PendingInput, busy: bool, actionable: bool) -> bool {
    actionable && !busy && item.delivery == PendingDelivery::Queue
}

pub(super) fn render(state: &State, draft_locked: bool, buttons: &ToolControls) -> AnyElement {
    let palette = buttons.palette;
    let busy = state.chat.pending_input_busy;
    let mut body = column().gap_3();

    if busy {
        body = body.child(
            div()
                .id("pending-busy")
                .role(Role::Status)
                .text_size(px(12.))
                .text_color(rgb(palette.current_ink))
                .child("Updating pending queue…"),
        );
    }

    match queue_state(state) {
        QueueState::Loading => {
            body = body.child(card(palette).child("Reading pending message queue…"));
        }
        QueueState::Failed(error) => {
            body = body.child(read_failed(error, palette));
        }
        QueueState::Offline => {
            body = body.child(offline_card(
                "Reconnect to inspect or modify the pending message queue.",
                palette,
            ));
        }
        QueueState::Empty => {
            body = body.child(
                card(palette).child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("No pending messages are queued for this Session."),
                ),
            );
        }
        QueueState::Ready {
            items,
            actionable_revision,
        } => {
            let actionable = actionable_revision.is_some();
            if !actionable {
                body = body.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(palette.warning_ink))
                        .child("Reconnecting · last confirmed queue shown read-only."),
                );
            }
            for (index, item) in items.iter().enumerate() {
                let (delivery_label, delivery_tone) = match item.delivery {
                    PendingDelivery::Queue => ("Queued", palette.warning_ink),
                    PendingDelivery::Steer => ("Steering · next step", palette.current_ink),
                };
                let safe_text = view::safe_text(&item.text);
                let mut actions = div().flex().flex_wrap().gap_2();
                if item.delivery == PendingDelivery::Queue {
                    actions = actions.child(buttons.primary_action_id(
                        format!("pending-steer-{}", item.id),
                        "Send now",
                        can_promote(item, busy, actionable),
                        Event::PendingAction {
                            message_id: item.id.clone(),
                            action: PendingInputAction::Steer,
                        },
                    ));
                }
                if item.edit_revision.is_some() {
                    actions = actions.child(buttons.action_id(
                        format!("pending-edit-{}", item.id),
                        "Edit",
                        actionable && !busy,
                        Event::EditPending(item.clone()),
                    ));
                }
                actions = actions
                    .child(buttons.action_id(
                        format!("pending-copy-{}", item.id),
                        "Copy to composer",
                        actionable && !draft_locked && !busy,
                        Event::CopyPending(item.clone()),
                    ))
                    .child(buttons.danger_action_id(
                        format!("pending-withdraw-{}", item.id),
                        "Withdraw",
                        actionable && !busy,
                        Event::PendingAction {
                            message_id: item.id.clone(),
                            action: PendingInputAction::Remove,
                        },
                    ));
                body = body.child(
                    card(palette)
                        .id(format!("pending-item-{}", item.id))
                        .debug_selector({
                            let id = format!("pending-item-{}", item.id);
                            move || id
                        })
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(palette.tertiary_ink))
                                        .child(format!("Pending · {}", index + 1)),
                                )
                                .child(status_badge(delivery_label, delivery_tone, palette)),
                        )
                        .child(panels::caps("Message", palette))
                        .child(
                            panels::field_frame(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .text_color(rgb(palette.ink))
                                    .child(heard_line(safe_text))
                                    .into_any_element(),
                                palette,
                            )
                            .h_auto()
                            .min_h(px(36.))
                            .py_2(),
                        )
                        .child(actions),
                );
            }
        }
    }

    body.child(div().flex().gap_2().child(buttons.action_id(
        "pending-open-composer".into(),
        "Open composer",
        true,
        Event::Close,
    )))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(items: Vec<PendingInput>) -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        state.chat.pending_inputs = Read::Ready(ui::AtRevision {
            revision: 7,
            value: items,
        });
        state
    }

    #[test]
    fn queue_state_distinguishes_empty_failed_offline_and_ready_in_order() {
        let empty = state_with(Vec::new());
        assert_eq!(queue_state(&empty), QueueState::Empty);

        let mut failed = state_with(Vec::new());
        failed.chat.pending_inputs = Read::Failed("boom".into());
        assert_eq!(queue_state(&failed), QueueState::Failed("boom"));

        let mut offline = state_with(vec![PendingInput {
            edit_revision: None,
            id: "m1".into(),
            text: "First".into(),
            delivery: PendingDelivery::Queue,
        }]);
        offline.connection.phase = ui::ConnectionPhase::Reconnecting;
        match queue_state(&offline) {
            QueueState::Ready {
                items,
                actionable_revision,
            } => {
                assert_eq!(items.len(), 1);
                assert_eq!(actionable_revision, None);
            }
            other => panic!("expected read-only Ready while reconnecting, got {other:?}"),
        }

        let q = PendingInput {
            edit_revision: None,
            id: "m1".into(),
            text: "Queued".into(),
            delivery: PendingDelivery::Queue,
        };
        let s = PendingInput {
            edit_revision: None,
            id: "m2".into(),
            text: "Steering".into(),
            delivery: PendingDelivery::Steer,
        };
        assert!(can_promote(&q, false, true));
        assert!(!can_promote(&q, true, true));
        assert!(!can_promote(&q, false, false));
        assert!(!can_promote(&s, false, true));
    }

    #[gpui::test]
    fn stale_pending_queue_cannot_replace_the_composer(cx: &mut gpui::TestAppContext) {
        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut state = state_with(vec![PendingInput {
                    edit_revision: None,
                    id: "old".into(),
                    text: "old text".into(),
                    delivery: PendingDelivery::Queue,
                }]);
                state.connection.phase = ui::ConnectionPhase::Reconnecting;
                render(
                    &state,
                    false,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View);
        cx.run_until_parked();
        assert!(cx.debug_bounds("pending-item-old").is_some());
        assert!(cx.debug_bounds("pending-edit-old").is_none());
    }

    #[gpui::test]
    fn pending_panel_keeps_unique_controls_per_message(cx: &mut gpui::TestAppContext) {
        let state = state_with(vec![
            PendingInput {
                id: "msg_a".into(),
                text: "Check macOS fonts".into(),
                edit_revision: Some(0),
                delivery: PendingDelivery::Queue,
            },
            PendingInput {
                edit_revision: None,
                id: "msg_b".into(),
                text: "Run clippy".into(),
                delivery: PendingDelivery::Steer,
            },
        ]);
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.state,
                    false,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        assert!(cx.debug_bounds("pending-edit-msg_a").is_some());
        assert!(cx.debug_bounds("pending-edit-msg_b").is_none());
        assert!(cx.debug_bounds("pending-item-msg_a").is_some());
        assert!(cx.debug_bounds("pending-item-msg_b").is_some());
        assert!(cx.debug_bounds("pending-steer-msg_a").is_some());
        assert!(cx.debug_bounds("pending-steer-msg_b").is_none());
        assert!(cx.debug_bounds("pending-withdraw-msg_a").is_some());
        assert!(cx.debug_bounds("pending-withdraw-msg_b").is_some());
    }

    #[gpui::test]
    fn a_queued_message_is_heard_with_its_own_words_once(cx: &mut gpui::TestAppContext) {
        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let state = state_with(vec![PendingInput {
                    edit_revision: None,
                    id: "msg_a".into(),
                    text: "Check macOS fonts".into(),
                    delivery: PendingDelivery::Queue,
                }]);
                crate::gpui_view::spoken_log::take();
                render(
                    &state,
                    false,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View);
        cx.run_until_parked();
        let names = crate::gpui_view::spoken_log::names();
        assert_eq!(
            names
                .iter()
                .filter(|name| *name == "Check macOS fonts")
                .count(),
            1,
            "{names:?}"
        );
    }
}
