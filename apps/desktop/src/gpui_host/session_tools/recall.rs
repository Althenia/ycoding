use super::*;
use crate::ui::TranscriptNotice;
use ycoding_client::recall;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RecallEntry {
    pub id: String,
    pub created: f64,
    pub turn_index: Option<usize>,
    pub turn_message_id: Option<String>,
    pub title: String,
    pub meta: String,
    pub record: serde_json::Value,
    pub injected_count: usize,
    pub withheld_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum RecallState {
    Loading,
    Failed(String),
    Unloaded,
    Empty,
    Ready {
        entries: Vec<RecallEntry>,
        stale: bool,
    },
}

fn valid_receipt_item(item: &serde_json::Value) -> bool {
    fn text<'a>(v: &'a serde_json::Value, k: &str) -> Option<&'a str> {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
    }
    matches!(text(item, "kind"), Some("memory" | "skill"))
        && text(item, "id").is_some()
        && matches!(
            text(item, "stage"),
            Some("candidate" | "rejected" | "selected" | "injected" | "restored")
        )
        && matches!(
            text(item, "method"),
            Some("explicit" | "cue" | "exact" | "bm25" | "semantic" | "rrf")
        )
        && text(&item["source"], "id").is_some()
        && text(&item["source"], "revision").is_some()
}

fn owning_turn(messages: &[ui::Message], created: f64) -> (Option<usize>, Option<String>) {
    let mut turn_index: usize = 0;
    let mut current: Option<(usize, String)> = None;
    for message in messages {
        if message.created as f64 > created {
            break;
        }
        if message.from_user {
            turn_index += 1;
            current = Some((turn_index, message.id.clone()));
        }
    }
    match current {
        Some((idx, id)) => (Some(idx), Some(id)),
        None => (None, None),
    }
}

pub(super) fn collect_recall(state: &State) -> RecallState {
    let Some(session_id) = state.chat.selected_session.as_deref() else {
        return RecallState::Unloaded;
    };
    let Some(history) = state.chat.transcript_history.as_ref().filter(|history| {
        history.session_id == session_id && history.generation == state.connection.generation
    }) else {
        return RecallState::Unloaded;
    };
    let stale = state.connection.revision() != Some(history.revision);
    let notices = match &history.notices {
        Read::Loading => return RecallState::Loading,
        Read::Failed(error) => return RecallState::Failed(error.clone()),
        Read::Unavailable => return RecallState::Unloaded,
        Read::Ready(rows) => rows,
    };
    let messages = view::displayable(&state.chat.transcript, &state.connection)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut entries = Vec::new();
    for notice in notices {
        let TranscriptNotice::Recall(record) = notice else {
            continue;
        };
        let Some(summary) = recall::summary(record) else {
            continue;
        };
        let Some(id) = record["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let created = record["created"].as_f64().unwrap_or(0.0);
        let items = record["data"]["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| valid_receipt_item(item))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let injected_count = items
            .iter()
            .filter(|item| {
                matches!(
                    item.get("stage").and_then(serde_json::Value::as_str),
                    Some("injected" | "restored")
                )
            })
            .count();
        let withheld_count = items.len().saturating_sub(injected_count);
        let (turn_index, turn_message_id) = owning_turn(messages, created);
        entries.push(RecallEntry {
            id: id.to_owned(),
            created,
            turn_index,
            turn_message_id,
            title: summary.title,
            meta: summary.meta,
            record: record.clone(),
            injected_count,
            withheld_count,
        });
    }
    entries.sort_by(|a, b| {
        a.created
            .total_cmp(&b.created)
            .then_with(|| a.id.cmp(&b.id))
    });
    if entries.is_empty() {
        RecallState::Empty
    } else {
        RecallState::Ready { entries, stale }
    }
}

pub(super) fn format_copy_text(entry: &RecallEntry, withheld: bool) -> String {
    let mut lines = vec![format!("{} · {}", entry.title, entry.meta)];
    for detail in recall::details(&entry.record, withheld) {
        if detail.label.is_empty() {
            lines.push(detail.value);
        } else {
            lines.push(format!("{}: {}", detail.label, detail.value));
        }
    }
    lines.join("\n")
}

pub(super) fn render(
    state: &State,
    expanded: &[String],
    withheld_open: &[String],
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let mut body = column().gap_3();

    body = body.child(
        div()
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child("Recall sources recorded per turn. Private reasoning is never exposed here."),
    );

    match collect_recall(state) {
        RecallState::Loading => {
            body = body.child(card(palette).child("Reading Cue & Recall history…"));
        }
        RecallState::Failed(error) => {
            body = body.child(
                card(palette)
                    .child(status_badge("Read failed", palette.danger_ink, palette))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(palette.danger_ink))
                            .child(view::safe_text(&error)),
                    ),
            );
        }
        RecallState::Unloaded => {
            body = body.child(
                card(palette).child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("Refresh Session state to load Cue & Recall history."),
                ),
            );
        }
        RecallState::Empty => {
            body = body.child(
                card(palette).child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("No Cue & Recall receipts are recorded for this Session."),
                ),
            );
        }
        RecallState::Ready { entries, stale } => {
            let total_injected: usize = entries.iter().map(|entry| entry.injected_count).sum();
            let total_withheld: usize = entries.iter().map(|entry| entry.withheld_count).sum();
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        shell::mono()
                            .text_size(px(11.5))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!(
                                "{} receipt{} · {} source{} injected{}",
                                entries.len(),
                                if entries.len() == 1 { "" } else { "s" },
                                total_injected,
                                if total_injected == 1 { "" } else { "s" },
                                if total_withheld > 0 {
                                    format!(" · {total_withheld} withheld")
                                } else {
                                    String::new()
                                },
                            )),
                    )
                    .when(stale, |row| {
                        row.child(status_badge("Last confirmed", palette.warning_ink, palette))
                    }),
            );

            for entry in entries {
                let is_open = expanded.iter().any(|id| id == &entry.id);
                let show_withheld = withheld_open.iter().any(|id| id == &entry.id);
                let mut item_card = card(palette)
                    .id(format!("recall-card-{}", entry.id))
                    .debug_selector({
                        let id = format!("recall-card-{}", entry.id);
                        move || id
                    });

                let head = div()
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
                            .when_some(entry.turn_index, |row, idx| {
                                row.child(status_badge(
                                    &format!("Turn {idx}"),
                                    palette.current_ink,
                                    palette,
                                ))
                            })
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(view::safe_text(&entry.title)),
                            ),
                    )
                    .child(
                        shell::mono()
                            .text_size(px(11.5))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(view::safe_text(&entry.meta)),
                    );
                item_card = item_card.child(head);

                let mut actions = div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(buttons.choice_id(
                        format!("recall-toggle-{}", entry.id),
                        if is_open {
                            "Hide sources"
                        } else {
                            "Expand sources"
                        },
                        is_open,
                        true,
                        Event::ToggleRecall(entry.id.clone()),
                    ))
                    .child(buttons.action_id(
                        format!("recall-copy-{}", entry.id),
                        "Copy receipt",
                        true,
                        Event::CopyText(
                            format_copy_text(&entry, show_withheld),
                            "Recall receipt copied.",
                        ),
                    ));
                if let Some(turn_id) = &entry.turn_message_id {
                    actions = actions.child(buttons.action_id(
                        format!("recall-jump-{}", entry.id),
                        "Jump to turn",
                        true,
                        Event::JumpTurn {
                            message_id: turn_id.clone(),
                            view: crate::atelier::View::Focus,
                        },
                    ));
                }
                item_card = item_card.child(actions);

                if is_open {
                    let mut details_col = div()
                        .id(format!("recall-details-{}", entry.id))
                        .debug_selector({
                            let id = format!("recall-details-{}", entry.id);
                            move || id
                        })
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgb(palette.divider));
                    for detail in recall::details(&entry.record, show_withheld) {
                        if detail.label == "withheld" {
                            details_col = details_col.child(buttons.choice_id(
                                format!("recall-withheld-{}", entry.id),
                                &format!(
                                    "{} ({})",
                                    view::safe_text(&detail.value),
                                    if show_withheld { "hide" } else { "show" }
                                ),
                                show_withheld,
                                true,
                                Event::ToggleRecallWithheld(entry.id.clone()),
                            ));
                        } else if detail.label.is_empty() {
                            details_col = details_col.child(
                                div()
                                    .pt_1()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(view::safe_text(&detail.value)),
                            );
                        } else {
                            details_col = details_col.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.tertiary_ink))
                                            .child(view::safe_text(&detail.label)),
                                    )
                                    .child(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.secondary_ink))
                                            .child(view::safe_text(&detail.value)),
                                    ),
                            );
                        }
                    }
                    item_card = item_card.child(details_col);
                }

                body = body.child(item_card);
            }
        }
    }

    body.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_recall() -> serde_json::Value {
        json!({
            "type": "session.recall.recorded",
            "id": "rec_1",
            "created": 150,
            "cue": {"kind": "prompt", "subject": "fonts"},
            "data": {
                "trigger": "cue",
                "outcome": "injected",
                "methods": ["semantic"],
                "elapsedMs": 42,
                "injectedTokens": 18,
                "budgetTokens": 200,
                "items": [
                    {
                        "kind": "memory",
                        "id": "desktop-fonts",
                        "stage": "injected",
                        "method": "semantic",
                        "reason": "matched Geist weight",
                        "source": {"id": "docs/fonts.md", "revision": "r3"},
                        "scores": {"semantic": 0.91, "rank": 0},
                        "okf": {"type": "fact", "trust": "trusted", "freshness": "fresh", "lifecycle": "active"},
                        "tokens": 18
                    },
                    {
                        "kind": "skill",
                        "id": "unused",
                        "stage": "rejected",
                        "method": "cue",
                        "rejection": "duplicate",
                        "source": {"id": "skills/test", "revision": "r1"}
                    }
                ]
            }
        })
    }

    fn state_with_history(notices: Read<Vec<TranscriptNotice>>) -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 1,
        };
        state.connection.generation = 2;
        state.chat.selected_session = Some("ses_1".into());
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 9,
            value: vec![
                ui::Message {
                    id: "u1".into(),
                    created: 100,
                    streaming: false,
                    author: "you".into(),
                    text: "Fix fonts".into(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                },
                ui::Message {
                    id: "a1".into(),
                    created: 200,
                    streaming: false,
                    author: "assistant".into(),
                    text: "Done".into(),
                    from_user: false,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![ui::MessagePart::Reasoning(ui::ReasoningPart::from(
                        "SECRET REASONING TEXT",
                    ))],
                    rating: None,
                },
            ],
        });
        state.chat.transcript_history = Some(ui::TranscriptHistory {
            session_id: "ses_1".into(),
            revision: 9,
            generation: 2,
            notices,
        });
        state
    }

    #[test]
    fn collect_recall_binds_turns_counts_withheld_and_excludes_reasoning() {
        let state =
            state_with_history(Read::Ready(vec![TranscriptNotice::Recall(sample_recall())]));
        match collect_recall(&state) {
            RecallState::Ready { entries, stale } => {
                assert!(!stale);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].turn_index, Some(1));
                assert_eq!(entries[0].turn_message_id.as_deref(), Some("u1"));
                assert_eq!(entries[0].injected_count, 1);
                assert_eq!(entries[0].withheld_count, 1);
                let copied = format_copy_text(&entries[0], true);
                assert!(copied.contains("docs/fonts.md @ r3"));
                assert!(copied.contains("0.91"));
                assert!(!copied.contains("SECRET REASONING TEXT"));
            }
            other => panic!("expected Ready, got {other:?}"),
        }
        assert_eq!(
            collect_recall(&state_with_history(Read::Loading)),
            RecallState::Loading
        );
        assert_eq!(
            collect_recall(&state_with_history(Read::Ready(Vec::new()))),
            RecallState::Empty
        );
    }

    #[gpui::test]
    fn recall_panel_expands_sources_and_withheld_toggle(cx: &mut gpui::TestAppContext) {
        let state =
            state_with_history(Read::Ready(vec![TranscriptNotice::Recall(sample_recall())]));
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.state,
                    &["rec_1".into()],
                    &[],
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        assert!(cx.debug_bounds("recall-card-rec_1").is_some());
        assert!(cx.debug_bounds("recall-details-rec_1").is_some());
        assert!(cx.debug_bounds("recall-withheld-rec_1").is_some());
        assert!(cx.debug_bounds("recall-jump-rec_1").is_some());
    }
}
