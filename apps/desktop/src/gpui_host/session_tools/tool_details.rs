use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ToolRecord {
    pub turn_index: Option<usize>,
    pub turn_message_id: Option<String>,
    pub message_id: String,
    pub item: view::ToolItem,
    pub exit_code: Option<i64>,
    pub failed: bool,
}

pub(super) fn extract_exit_code(structured: Option<&str>, result: Option<&str>) -> Option<i64> {
    for raw in [structured, result].into_iter().flatten() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        for key in ["exitCode", "exit_code", "exit"] {
            if let Some(code) = value.get(key).and_then(serde_json::Value::as_i64) {
                return Some(code);
            }
            if let Some(code) = value
                .get("metadata")
                .and_then(|meta| meta.get(key))
                .and_then(serde_json::Value::as_i64)
            {
                return Some(code);
            }
        }
    }
    None
}

pub(super) fn collect_tools(messages: &[ui::Message]) -> Vec<ToolRecord> {
    let mut records = Vec::new();
    let mut turn_index: usize = 0;
    let mut turn_message_id: Option<String> = None;
    for message in messages {
        if message.from_user {
            turn_index += 1;
            turn_message_id = Some(message.id.clone());
            continue;
        }
        for part in &message.parts {
            let Some(item) = view::build_tool_item(part) else {
                continue;
            };
            let ui::MessagePart::Tool {
                structured, result, ..
            } = part
            else {
                continue;
            };
            let exit_code = extract_exit_code(structured.as_deref(), result.as_deref());
            let status_lower = item.status.trim().to_ascii_lowercase();
            let failed = item.error.is_some()
                || exit_code.is_some_and(|code| code != 0)
                || matches!(
                    status_lower.as_str(),
                    "error" | "failed" | "cancelled" | "canceled" | "timeout"
                );
            records.push(ToolRecord {
                turn_index: (turn_index > 0).then_some(turn_index),
                turn_message_id: turn_message_id.clone(),
                message_id: message.id.clone(),
                item,
                exit_code,
                failed,
            });
        }
    }
    records
}

pub(super) fn filter_tools<'a>(
    tools: &'a [ToolRecord],
    failed_only: bool,
    turn_filter: Option<&str>,
) -> Vec<&'a ToolRecord> {
    tools
        .iter()
        .filter(|tool| {
            (!failed_only || tool.failed)
                && turn_filter.is_none_or(|id| tool.turn_message_id.as_deref() == Some(id))
        })
        .collect()
}

pub(super) fn render(
    state: &State,
    failed_only: bool,
    turn_filter: Option<&str>,
    selected_id: Option<&(String, String)>,
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let mut body = column().gap_3();

    match &state.chat.transcript {
        Read::Loading => {
            return body
                .child(card(palette).child("Reading tool calls…"))
                .into_any_element();
        }
        Read::Failed(error) => {
            return body.child(read_failed(error, palette)).into_any_element();
        }
        _ => {}
    }

    let Some(messages) = view::displayable(&state.chat.transcript, &state.connection) else {
        return body
            .child(offline_card(
                "Reconnect to inspect tool inputs, outputs, and statuses.",
                palette,
            ))
            .into_any_element();
    };

    let all_tools = collect_tools(messages);
    let failed_count = all_tools.iter().filter(|tool| tool.failed).count();
    let visible = filter_tools(&all_tools, failed_only, turn_filter);

    let toolbar = div()
        .id("tool-details-toolbar")
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(buttons.choice_id(
                    "tool-details-filter-all".into(),
                    &format!("All ({})", all_tools.len()),
                    !failed_only,
                    true,
                    Event::ToggleFailedTools,
                ))
                .child(buttons.choice_id(
                    "tool-details-filter-failed".into(),
                    &format!("Failed ({failed_count})"),
                    failed_only,
                    true,
                    Event::ToggleFailedTools,
                ))
                .when_some(turn_filter, |row, id| {
                    row.child(buttons.action_id(
                        "tool-details-clear-turn".into(),
                        &format!("Turn {id} ×"),
                        true,
                        Event::ClearToolTurnFilter,
                    ))
                }),
        );
    body = body.when(failed_count > 0 || turn_filter.is_some(), |body| {
        body.child(toolbar)
    });
    if all_tools.is_empty() {
        return body
            .child(card(palette).child("No tool calls in the loaded transcript window."))
            .into_any_element();
    }
    if visible.is_empty() {
        return body
            .child(card(palette).child("No tool calls match the active filter."))
            .into_any_element();
    }

    let selected = match selected_id {
        Some((message, call)) => visible
            .iter()
            .copied()
            .find(|tool| &tool.message_id == message && &tool.item.id == call),
        None => visible.first().copied(),
    };

    let mut list = div().id("tool-details-list").flex().flex_col().gap_1();
    for tool in &visible {
        let active = selected
            .is_some_and(|item| item.message_id == tool.message_id && item.item.id == tool.item.id);
        let turn_tag = tool
            .turn_index
            .map_or_else(String::new, |idx| format!("T{idx} · "));
        let exit_tag = tool
            .exit_code
            .map_or_else(String::new, |code| format!(" · exit {code}"));
        let duration_tag = tool
            .item
            .duration
            .as_deref()
            .map_or_else(String::new, |dur| format!(" · {dur}"));
        let label = format!(
            "{turn_tag}{} · {}{duration_tag}{exit_tag}",
            tool.item.display_name, tool.item.status
        );
        list = list.child(buttons.choice_id(
            format!(
                "tool-details-row-{}:{}:{}",
                tool.message_id.len(),
                tool.message_id,
                tool.item.id
            ),
            &label,
            active,
            true,
            Event::SelectToolCall(tool.message_id.clone(), tool.item.id.clone()),
        ));
    }

    let calls = (visible.len() > 1).then(|| {
        card(palette)
            .child(panels::caps("Tool calls", palette))
            .child(list)
    });
    let Some(selected) = selected else {
        return body.children(calls).child(card(palette)
            .id("tool-details-stale")
            .debug_selector(|| "tool-details-stale".into())
            .child("The selected call is no longer in the loaded history. Choose another call.")).into_any_element();
    };
    let mut detail_card = column()
        .gap_3()
        .id("tool-details-inspector")
        .debug_selector(|| "tool-details-inspector".into())
        .child(
            column()
                .pb_3()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(heard_line(view::safe_text(&selected.item.display_name))),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if selected.failed {
                            palette.danger_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(heard_line(match selected.item.duration.as_deref() {
                            Some(duration) => format!("{} · {duration}", selected.item.status),
                            None => selected.item.status.clone(),
                        })),
                ),
        );
    let mut actions = div().flex().flex_wrap().gap_2();
    if let Some(output) = &selected.item.output {
        actions = actions.child(buttons.action_id(
            "tool-details-copy-output".into(),
            "Copy output",
            true,
            Event::CopyText(output.clone(), "Tool output copied."),
        ));
    }
    actions = actions
        .child(buttons.action_id(
            "tool-details-open-terminals".into(),
            "Open shell output",
            true,
            Event::Tab(Tab::Terminals),
        ))
        .child(buttons.action_id(
            "tool-details-copy-all".into(),
            "Copy full details",
            true,
            Event::CopyText(selected.item.copy_text.clone(), "Tool details copied."),
        ));
    if let Some(input) = &selected.item.input {
        actions = actions.child(buttons.action_id(
            "tool-details-copy-input".into(),
            "Copy input",
            true,
            Event::CopyText(input.clone(), "Tool input copied."),
        ));
    }
    if let Some(turn_id) = &selected.turn_message_id {
        actions = actions.child(buttons.action_id(
            "tool-details-jump-turn".into(),
            "Jump to turn",
            true,
            Event::JumpTurn {
                message_id: turn_id.clone(),
                view: crate::atelier::View::Focus,
            },
        ));
    }
    if let Some(err) = &selected.item.error {
        let heading = match &err.kind {
            Some(kind) => format!("Failure ({kind})"),
            None => "Failure".to_owned(),
        };
        detail_card = detail_card.child(
            div()
                .id("tool-details-error")
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded(px(tokens::RADIUS_CONTROL))
                .bg(rgb(palette.danger_tonal))
                .border_1()
                .border_color(rgb(palette.danger_ink))
                .child(crate::gpui_view::says(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.danger_ink)),
                    gpui::Role::Label,
                    heading,
                ))
                .child(crate::gpui_view::says(
                    shell::mono()
                        .text_size(px(12.))
                        .text_color(rgb(palette.ink)),
                    gpui::Role::Label,
                    view::safe_text(&err.message),
                )),
        );
    }

    if selected.item.input.is_some() || selected.item.output.is_some() {
        detail_card = detail_card.child(code_well(
            terminal_text(
                selected.item.input.as_deref(),
                selected.item.output.as_deref(),
                selected.exit_code.map(|code| format!("exit {code}")),
            ),
            palette,
        ));
    }
    if let Some(structured) = selected
        .item
        .structured
        .as_ref()
        .filter(|_| selected.item.output.is_none())
    {
        detail_card = detail_card
            .child(panels::caps("Structured result", palette))
            .child(code_well(structured.clone(), palette));
    }
    if selected.item.input.is_none()
        && selected.item.output.is_none()
        && selected.item.structured.is_none()
        && selected.item.error.is_none()
    {
        detail_card = detail_card.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("No input or output payload was recorded for this tool call."),
        );
    }

    body.child(detail_card.child(actions))
        .children(calls)
        .into_any_element()
}

fn terminal_text(input: Option<&str>, output: Option<&str>, exit: Option<String>) -> String {
    let command = input.map(|input| {
        serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|value| {
                value["command"]
                    .as_str()
                    .map(|command| format!("$ {command}"))
            })
            .unwrap_or_else(|| input.to_owned())
    });
    [command, output.map(str::to_owned), exit]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tool_card_shows_the_command_its_output_and_exit_in_one_block() {
        assert_eq!(
            terminal_text(
                Some(r#"{"command":"bun test"}"#),
                Some("2 passed"),
                Some("exit 0".into())
            ),
            "$ bun test\n\n2 passed\n\nexit 0"
        );
        assert_eq!(terminal_text(Some("raw"), None, None), "raw");
    }

    fn sample_messages() -> Vec<ui::Message> {
        vec![
            ui::Message {
                id: "u1".into(),
                created: 1,
                streaming: false,
                author: "you".into(),
                text: "Run tests".into(),
                from_user: true,
                delivery: ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            },
            ui::Message {
                id: "a1".into(),
                created: 2,
                streaming: false,
                author: "assistant".into(),
                text: String::new(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![
                    ui::MessagePart::Tool {
                        id: "t_ok".into(),
                        name: "shell".into(),
                        status: "completed".into(),
                        input: r#"{"command":"bun test"}"#.into(),
                        content: vec!["2 passed".into()],
                        executed: Some(true),
                        time: ui::ToolTime {
                            created: Some(10),
                            ran: Some(10),
                            completed: Some(158),
                        },
                        structured: Some(r#"{"exitCode":0}"#.into()),
                        result: None,
                        error: None,
                    },
                    ui::MessagePart::Tool {
                        id: "t_err".into(),
                        name: "shell".into(),
                        status: "error".into(),
                        input: r#"{"command":"cargo test"}"#.into(),
                        content: vec!["assertion failed".into()],
                        executed: Some(true),
                        time: ui::ToolTime::default(),
                        structured: Some(r#"{"exit_code":101}"#.into()),
                        result: None,
                        error: Some(ui::ToolError {
                            kind: Some("exit".into()),
                            message: "Process exited 101".into(),
                        }),
                    },
                ],
                rating: None,
            },
        ]
    }

    #[test]
    fn collect_tools_extracts_exit_codes_failures_and_turn_scope() {
        let tools = collect_tools(&sample_messages());
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].exit_code, Some(0));
        assert!(!tools[0].failed);
        assert_eq!(tools[0].turn_index, Some(1));
        assert_eq!(tools[0].item.duration.as_deref(), Some("148ms"));
        assert_eq!(tools[1].exit_code, Some(101));
        assert!(tools[1].failed);
        assert_eq!(filter_tools(&tools, true, None).len(), 1);
        assert_eq!(filter_tools(&tools, false, Some("u1")).len(), 2);
        assert_eq!(filter_tools(&tools, false, Some("other")).len(), 0);
        assert_eq!(extract_exit_code(Some("not json"), None), None);
    }

    #[gpui::test]
    fn stale_tool_selection_never_offers_copy_from_an_unrelated_call(
        cx: &mut gpui::TestAppContext,
    ) {
        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut state = State::default();
                state.connection.phase = ui::ConnectionPhase::Ready {
                    revision: 4,
                    version: "test".into(),
                    pid: 1,
                };
                state.chat.transcript = Read::Ready(ui::AtRevision {
                    revision: 4,
                    value: sample_messages(),
                });
                render(
                    &state,
                    false,
                    None,
                    Some(&("removed".into(), "t_err".into())),
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View);
        cx.run_until_parked();
        assert!(cx.debug_bounds("tool-details-copy-all").is_none());
        assert!(cx.debug_bounds("tool-details-stale").is_some());
    }

    #[gpui::test]
    fn tool_details_renders_selected_failure_and_copy_actions(cx: &mut gpui::TestAppContext) {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 4,
            value: sample_messages(),
        });
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.state,
                    false,
                    None,
                    Some(&("a1".into(), "t_err".into())),
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tool-details-inspector").is_some());
        assert!(cx.debug_bounds("tool-details-copy-all").is_some());
        assert!(cx.debug_bounds("tool-details-copy-input").is_some());
        assert!(cx.debug_bounds("tool-details-copy-output").is_some());
        assert!(cx.debug_bounds("tool-details-jump-turn").is_some());
    }

    #[gpui::test]
    fn copy_output_of_a_failed_call_gives_exactly_the_recorded_output(
        cx: &mut gpui::TestAppContext,
    ) {
        let copied = Rc::new(std::cell::RefCell::new(Vec::new()));
        struct View {
            state: State,
            copied: Rc<std::cell::RefCell<Vec<(String, &'static str)>>>,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let copied = self.copied.clone();
                render(
                    &self.state,
                    false,
                    None,
                    Some(&("a1".into(), "t_err".into())),
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(move |event| {
                            if let Event::CopyText(text, notice) = event {
                                copied.borrow_mut().push((text, notice));
                            }
                        }),
                    },
                )
            }
        }
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 4,
            value: sample_messages(),
        });
        let seen = copied.clone();
        let (_, cx) = cx.add_window_view(move |_, _| View { state, copied });
        cx.simulate_resize(gpui::size(px(1000.), px(1400.)));
        cx.run_until_parked();
        let button = cx.debug_bounds("tool-details-copy-output").unwrap();
        cx.simulate_click(button.center(), Default::default());
        assert_eq!(
            *seen.borrow(),
            [("assertion failed".to_owned(), "Tool output copied.")]
        );
    }
}
