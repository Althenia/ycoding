use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TurnEntry {
    pub index: usize,
    pub message_id: String,
    pub consumed: bool,
    pub prompt_text: String,
    pub preview: String,
    pub reply_count: usize,
    pub tool_count: usize,
    pub failed_tool_count: usize,
    pub streaming: bool,
    pub has_attachments: bool,
}

fn is_failed_tool(status: &str, error: &Option<ui::ToolError>) -> bool {
    error.is_some()
        || matches!(
            status.trim().to_ascii_lowercase().as_str(),
            "error" | "failed" | "cancelled" | "canceled" | "timeout"
        )
}

fn preview_line(text: &str) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head = chars.by_ref().take(160).collect::<String>();
    if chars.next().is_some() {
        format!("{head}…")
    } else if head.is_empty() {
        "(empty prompt)".to_owned()
    } else {
        head
    }
}

pub(super) fn collect_turns(messages: &[ui::Message]) -> Vec<TurnEntry> {
    let mut turns: Vec<TurnEntry> = Vec::new();
    for message in messages {
        if message.from_user {
            let has_attachments = message
                .parts
                .iter()
                .any(|part| matches!(part, ui::MessagePart::Attachment { .. }));
            let prompt_text = if message.text.trim().is_empty() {
                message
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        ui::MessagePart::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                message.text.clone()
            };
            turns.push(TurnEntry {
                index: turns.len() + 1,
                message_id: message.id.clone(),
                consumed: message.delivery == ui::DeliveryStatus::Read,
                preview: preview_line(&prompt_text),
                prompt_text,
                reply_count: 0,
                tool_count: 0,
                failed_tool_count: 0,
                streaming: message.streaming,
                has_attachments,
            });
            continue;
        }
        let Some(current) = turns.last_mut() else {
            continue;
        };
        current.streaming |= message.streaming;
        let has_reply = !message.text.trim().is_empty()
            || message.parts.iter().any(|part| {
                matches!(
                    part,
                    ui::MessagePart::Reply { .. } | ui::MessagePart::Text(_)
                )
            });
        if has_reply {
            current.reply_count += 1;
        }
        for part in &message.parts {
            if let ui::MessagePart::Tool { status, error, .. } = part {
                current.tool_count += 1;
                if is_failed_tool(status, error) {
                    current.failed_tool_count += 1;
                }
            }
        }
    }
    turns
}

pub(super) fn filter_turns<'a>(turns: &'a [TurnEntry], query: &str) -> Vec<&'a TurnEntry> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return turns.iter().collect();
    }
    turns
        .iter()
        .filter(|turn| {
            let turn_label = format!("turn {}", turn.index);
            turn.prompt_text.to_ascii_lowercase().contains(&needle)
                || turn.message_id.to_ascii_lowercase().contains(&needle)
                || turn.index.to_string() == needle
                || turn_label.contains(&needle)
        })
        .collect()
}

pub(super) fn render(
    state: &State,
    query: &str,
    return_anchor: Option<&(crate::atelier::View, String)>,
    can_write: bool,
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let mut body = column().gap_3();

    if let Some((view, sheet)) = return_anchor {
        body = body.child(
            card(palette)
                .id("prompt-map-anchor")
                .debug_selector(|| "prompt-map-anchor".into())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(panels::caps("Return anchor", palette))
                                .child(
                                    shell::mono()
                                        .text_size(px(11.5))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(format!(
                                            "{} · {}",
                                            view.label(),
                                            view::safe_text(sheet)
                                        )),
                                ),
                        )
                        .child(buttons.action_id(
                            "prompt-map-restore-anchor".into(),
                            &format!("Return to {}", view.label()),
                            true,
                            Event::RestoreAnchor,
                        )),
                ),
        );
    }

    match &state.chat.transcript {
        Read::Loading => {
            return body
                .child(card(palette).child("Reading transcript turns…"))
                .into_any_element();
        }
        Read::Failed(error) => {
            return body
                .child(
                    card(palette)
                        .child(status_badge("Read failed", palette.danger_ink, palette))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(palette.danger_ink))
                                .child(view::safe_text(error)),
                        ),
                )
                .into_any_element();
        }
        _ => {}
    }

    let Some(messages) = view::displayable(&state.chat.transcript, &state.connection) else {
        return body
            .child(
                card(palette)
                    .child(status_badge("Offline", palette.warning_ink, palette))
                    .child("Reconnect to inspect turns in the Prompt map."),
            )
            .into_any_element();
    };

    let source = view::fork_source(state);
    let all_turns = collect_turns(messages);
    let turns = filter_turns(&all_turns, query);

    body = body.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                shell::mono()
                    .text_size(px(11.5))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(format!(
                        "{} of {} turn{} in loaded window",
                        turns.len(),
                        all_turns.len(),
                        if all_turns.len() == 1 { "" } else { "s" }
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(buttons.action_id(
                        "prompt-map-open-timeline".into(),
                        "Timeline",
                        true,
                        Event::OpenTimeline,
                    ))
                    .child(buttons.action_id(
                        "prompt-map-fork-session".into(),
                        "Fork session",
                        can_write,
                        Event::Manage(ui::SessionManage::Fork),
                    )),
            ),
    );

    if all_turns.is_empty() {
        body = body.child(card(palette).child("No user prompts in the loaded transcript window."));
    } else if turns.is_empty() {
        body = body.child(card(palette).child("No turns match the current filter."));
    } else {
        for turn in turns {
            let mut meta = div().flex().flex_wrap().items_center().gap_2().child(
                shell::mono()
                    .text_size(px(11.5))
                    .text_color(rgb(palette.current_ink))
                    .child(format!("Turn {}", turn.index)),
            );
            if turn.streaming {
                meta = meta.child(status_badge("Streaming", palette.current_ink, palette));
            }
            if turn.failed_tool_count > 0 {
                meta = meta.child(status_badge(
                    &format!("{} failed", turn.failed_tool_count),
                    palette.danger_ink,
                    palette,
                ));
            }
            if turn.has_attachments {
                meta = meta.child(status_badge("Attached", palette.secondary_ink, palette));
            }
            let counts = format!(
                "{} repl{} · {} tool{}",
                turn.reply_count,
                if turn.reply_count == 1 { "y" } else { "ies" },
                turn.tool_count,
                if turn.tool_count == 1 { "" } else { "s" },
            );
            let mut actions = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(buttons.primary_action_id(
                    format!("prompt-map-focus-{}", turn.message_id),
                    "Jump in Focus",
                    true,
                    Event::JumpTurn {
                        message_id: turn.message_id.clone(),
                        view: crate::atelier::View::Focus,
                    },
                ))
                .child(buttons.action_id(
                    format!("prompt-map-board-{}", turn.message_id),
                    "Open in Board",
                    true,
                    Event::JumpTurn {
                        message_id: turn.message_id.clone(),
                        view: crate::atelier::View::Canvas,
                    },
                ))
                .child(buttons.action_id(
                    format!("prompt-map-copy-{}", turn.message_id),
                    "Copy prompt",
                    !turn.prompt_text.is_empty(),
                    Event::CopyText(turn.prompt_text.clone(), "Prompt copied."),
                ));
            if let Some(source) = source.filter(|_| {
                turn.consumed && crate::workspace::valid_fork_boundary(&turn.message_id)
            }) {
                actions = actions.child(buttons.action_id(
                    format!("prompt-map-fork-turn-{}", turn.message_id),
                    "Fork before prompt",
                    can_write,
                    Event::Manage(ui::SessionManage::ForkAt {
                        session_id: source.page.session.clone(),
                        message_id: turn.message_id.clone(),
                        epoch: source.page.epoch.clone(),
                        revision: source.revision,
                        generation: source.generation,
                    }),
                ));
            }
            if turn.tool_count > 0 {
                actions = actions.child(buttons.action_id(
                    format!("prompt-map-tools-{}", turn.message_id),
                    "Inspect tools",
                    true,
                    Event::InspectTurnTools(turn.message_id.clone()),
                ));
            }
            body = body.child(
                card(palette)
                    .id(format!("prompt-map-turn-{}", turn.message_id))
                    .debug_selector({
                        let id = format!("prompt-map-turn-{}", turn.message_id);
                        move || id
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(meta)
                            .child(
                                shell::mono()
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(counts),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&turn.preview)),
                    )
                    .child(
                        shell::mono()
                            .text_size(px(11.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(view::safe_text(&turn.message_id)),
                    )
                    .child(actions),
            );
        }
    }

    body.child(
        div()
            .text_size(px(11.5))
            .text_color(rgb(palette.tertiary_ink))
            .child("After jumping, return from the workspace header. Fork before prompt copies only earlier messages. Fork session copies the full conversation."),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, from_user: bool, text: &str, parts: Vec<ui::MessagePart>) -> ui::Message {
        ui::Message {
            id: id.into(),
            created: 100,
            streaming: false,
            author: if from_user { "you" } else { "assistant" }.into(),
            text: text.into(),
            from_user,
            delivery: ui::DeliveryStatus::Sent,
            parts,
            rating: None,
        }
    }

    #[test]
    fn collect_turns_groups_replies_and_tools_and_excludes_reasoning() {
        let messages = vec![
            message("u1", true, "First prompt", Vec::new()),
            message(
                "a1",
                false,
                "Reply",
                vec![
                    ui::MessagePart::Reasoning(ui::ReasoningPart::from("PRIVATE THOUGHT")),
                    ui::MessagePart::Tool {
                        id: "t1".into(),
                        name: "shell".into(),
                        status: "error".into(),
                        input: "{}".into(),
                        content: Vec::new(),
                        executed: Some(true),
                        time: ui::ToolTime::default(),
                        structured: None,
                        result: None,
                        error: Some(ui::ToolError {
                            kind: None,
                            message: "failed".into(),
                        }),
                    },
                ],
            ),
            message("u2", true, "Second prompt about fonts", Vec::new()),
        ];
        let turns = collect_turns(&messages);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].index, 1);
        assert_eq!(turns[0].reply_count, 1);
        assert_eq!(turns[0].tool_count, 1);
        assert_eq!(turns[0].failed_tool_count, 1);
        assert!(!turns[0].preview.contains("PRIVATE THOUGHT"));
        assert_eq!(filter_turns(&turns, "fonts").len(), 1);
        assert_eq!(filter_turns(&turns, "turn 2")[0].message_id, "u2");
    }

    #[gpui::test]
    fn turn_fork_controls_are_distinct_from_whole_session_and_exclude_unread(
        cx: &mut gpui::TestAppContext,
    ) {
        struct View(State, Rc<dyn Fn(Event)>);
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.0,
                    "",
                    None,
                    true,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: self.1.clone(),
                    },
                )
            }
        }
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sent = events.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            View(
                crate::ui_state_tests::fork_source(),
                Rc::new(move |event| sent.borrow_mut().push(event)),
            )
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("prompt-map-fork-session").is_some());
        assert!(cx.debug_bounds("prompt-map-fork-turn-msg_first").is_some());
        let selected = cx.debug_bounds("prompt-map-fork-turn-msg_second").unwrap();
        cx.simulate_click(selected.center(), Default::default());
        cx.run_until_parked();
        assert!(
            matches!(&events.borrow()[..], [Event::Manage(change)] if change.prompt().contains("msg_second"))
        );
        assert!(cx.debug_bounds("prompt-map-fork-turn-msg_unread").is_none());
    }

    #[gpui::test]
    fn prompt_map_renders_turns_and_return_anchor(cx: &mut gpui::TestAppContext) {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![
                message("u1", true, "Audit session tools", Vec::new()),
                message(
                    "a1",
                    false,
                    "Checking",
                    vec![ui::MessagePart::Tool {
                        id: "t1".into(),
                        name: "shell".into(),
                        status: "completed".into(),
                        input: "{}".into(),
                        content: vec!["ok".into()],
                        executed: Some(true),
                        time: ui::ToolTime::default(),
                        structured: None,
                        result: None,
                        error: None,
                    }],
                ),
            ],
        });
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.state,
                    "",
                    Some(&(crate::atelier::View::Canvas, "prompt:u1".into())),
                    true,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        assert!(cx.debug_bounds("prompt-map-anchor").is_some());
        assert!(cx.debug_bounds("prompt-map-turn-u1").is_some());
        assert!(cx.debug_bounds("prompt-map-focus-u1").is_some());
        assert!(cx.debug_bounds("prompt-map-tools-u1").is_some());
    }
}
