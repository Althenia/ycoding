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
    pub record: std::sync::Arc<serde_json::Value>,
    pub injected_count: usize,
    pub withheld_count: usize,
}

const LISTED: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum RecallState {
    Loading,
    Failed(String),
    Unloaded,
    Empty,
    Ready {
        entries: Vec<RecallEntry>,
        stale: bool,
        left_out: bool,
        incomplete: bool,
        loading: bool,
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
    let mut left_out = crate::workspace::marked(notices, "olderLeftOut");
    let incomplete = crate::workspace::has_gap(notices);
    let loading = crate::workspace::marked(notices, "loading");
    let mut entries = Vec::new();
    let receipts = notices.partition_point(|notice| matches!(notice, TranscriptNotice::Recall(_)));
    for notice in notices[..receipts].iter().rev() {
        let TranscriptNotice::Recall(record) = notice else {
            continue;
        };
        let Some(summary) = recall::listed(record) else {
            continue;
        };
        let Some(id) = record["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if entries.len() == LISTED {
            left_out = true;
            break;
        }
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
    if entries.is_empty() && loading {
        RecallState::Loading
    } else if entries.is_empty() && !incomplete {
        RecallState::Empty
    } else {
        RecallState::Ready {
            entries,
            stale,
            left_out,
            incomplete,
            loading: loading && !stale,
        }
    }
}

fn gap_notes(
    loading: bool,
    incomplete: bool,
    left_out: bool,
) -> impl Iterator<Item = &'static str> {
    [
        (loading, "Older recalls are still loading."),
        (incomplete, "Some recalls could not be read."),
        (left_out && !loading, "Older recalls are not listed here."),
    ]
    .into_iter()
    .filter_map(|(shown, note)| shown.then_some(note))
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

fn source_line(title: &str, open: bool) -> (String, String) {
    let name = view::safe_text(title);
    let mark = if open { "▾" } else { "▸" };
    (format!("{mark} {name}"), name)
}

type Rows = Vec<(String, String)>;

fn group_sources(rows: Rows) -> (Option<String>, Vec<(String, Rows)>) {
    let mut withheld = None;
    let mut sources: Vec<(String, Rows)> = Vec::new();
    for (label, value) in rows {
        if label == "withheld" {
            withheld = Some(value);
        } else if label.is_empty() {
            sources.push((value, Vec::new()));
        } else if let Some(source) = sources.last_mut() {
            source.1.push((label, value));
        } else {
            sources.push((String::new(), vec![(label, value)]));
        }
    }
    (withheld, sources)
}

pub(super) fn render(
    state: &State,
    expanded: &[String],
    withheld_open: &[String],
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let mut body = column().gap_3();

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
        RecallState::Ready {
            entries,
            stale,
            left_out,
            incomplete,
            loading,
        } => {
            for note in gap_notes(loading, incomplete, left_out) {
                body = body.child(
                    div()
                        .id(note)
                        .role(gpui::Role::Label)
                        .aria_label(note)
                        .text_size(px(12.5))
                        .text_color(rgb(palette.secondary_ink))
                        .child(note),
                );
            }
            let total_injected: usize = entries.iter().map(|entry| entry.injected_count).sum();
            let total_withheld: usize = entries.iter().map(|entry| entry.withheld_count).sum();
            let session = state
                .chat
                .session
                .as_ref()
                .map_or_else(|| "Session".to_owned(), |row| view::safe_text(&row.title));
            body = body.child(
                card(palette)
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(if total_injected == 1 {
                                "1 source recalled".to_owned()
                            } else {
                                format!("{total_injected} sources recalled")
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(if total_withheld > 0 {
                                format!("{session} · This project · {total_withheld} withheld")
                            } else {
                                format!("{session} · This project")
                            }),
                    )
                    .when(stale, |row| {
                        row.child(status_badge("Last confirmed", palette.warning_ink, palette))
                    }),
            );

            for entry in entries {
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

                let mut actions = div().flex().flex_wrap().gap_2().child(buttons.action_id(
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
                let rows = recall::details(&entry.record, show_withheld)
                    .into_iter()
                    .map(|detail| (detail.label.to_string(), detail.value.to_string()))
                    .collect::<Vec<_>>();
                let (withheld, sources) = group_sources(rows);
                for (index, (title, rows)) in sources.into_iter().enumerate() {
                    let key = format!("{}#{index}", entry.id);
                    let open = expanded.iter().any(|id| id == &key || id == &entry.id);
                    if !title.is_empty() {
                        let (text, name) = source_line(&title, open);
                        details_col = details_col.child(buttons.disclosure_id(
                            format!("recall-source-{key}"),
                            text,
                            name,
                            open,
                            Event::ToggleRecall(key),
                        ));
                    }
                    if open || title.is_empty() {
                        for (label, value) in rows {
                            details_col = details_col.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.tertiary_ink))
                                            .child(view::safe_text(&label)),
                                    )
                                    .child(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.secondary_ink))
                                            .child(view::safe_text(&value)),
                                    ),
                            );
                        }
                    }
                }
                if let Some(value) = withheld {
                    let text = format!(
                        "{} ({})",
                        view::safe_text(&value),
                        if show_withheld { "hide" } else { "show" }
                    );
                    details_col = details_col.child(buttons.disclosure_id(
                        format!("recall-withheld-{}", entry.id),
                        text.clone(),
                        text,
                        show_withheld,
                        Event::ToggleRecallWithheld(entry.id.clone()),
                    ));
                }
                item_card = item_card.child(details_col);

                body = body.child(item_card);
            }
        }
    }

    body.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheet_says_what_is_still_loading_or_could_not_be_read() {
        let receipt = || TranscriptNotice::Recall(std::sync::Arc::new(sample_recall()));
        let marker = |name: &str| {
            TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({name: true})))
        };
        let notes = |rows: Vec<TranscriptNotice>| match collect_recall(&state_with_history(
            Read::Ready(rows),
        )) {
            RecallState::Ready {
                loading,
                incomplete,
                left_out,
                ..
            } => gap_notes(loading, incomplete, left_out).collect::<Vec<_>>(),
            other => panic!("expected a list, got {other:?}"),
        };
        assert_eq!(
            notes(vec![marker("loading"), receipt()]),
            ["Older recalls are still loading."]
        );
        assert_eq!(
            notes(vec![marker("incomplete"), receipt()]),
            ["Some recalls could not be read."]
        );
        assert!(notes(vec![receipt()]).is_empty());
        assert_eq!(
            collect_recall(&state_with_history(Read::Ready(vec![marker("loading")]))),
            RecallState::Loading
        );
    }

    #[test]
    fn the_sheet_never_says_both_loading_and_not_listed() {
        let marker = |name: &str| {
            TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({name: true})))
        };
        let receipts = |count: usize| {
            (0..count).map(|index| {
                let mut record = sample_recall();
                record["id"] = format!("rec_{index}").into();
                TranscriptNotice::Recall(std::sync::Arc::new(record))
            })
        };
        let notes = |state: &State| match collect_recall(state) {
            RecallState::Ready {
                loading,
                incomplete,
                left_out,
                ..
            } => gap_notes(loading, incomplete, left_out).collect::<Vec<_>>(),
            other => panic!("expected a list, got {other:?}"),
        };
        let listed = |rows: Vec<TranscriptNotice>| notes(&state_with_history(Read::Ready(rows)));
        let capped = [marker("olderLeftOut"), marker("loading")]
            .into_iter()
            .chain(receipts(1))
            .collect();
        assert_eq!(listed(capped), ["Older recalls are still loading."]);
        let overfull = std::iter::once(marker("loading"))
            .chain(receipts(LISTED + 1))
            .collect();
        assert_eq!(listed(overfull), ["Older recalls are still loading."]);
        assert_eq!(
            listed(receipts(LISTED + 1).collect()),
            ["Older recalls are not listed here."]
        );
        assert!(listed(receipts(LISTED).collect()).is_empty());
        let full_with_gap = std::iter::once(marker("incomplete"))
            .chain(receipts(LISTED))
            .collect();
        assert_eq!(listed(full_with_gap), ["Some recalls could not be read."]);
        let mut disconnected = state_with_history(Read::Ready(
            std::iter::once(marker("loading"))
                .chain(receipts(1))
                .collect(),
        ));
        disconnected.connection.phase = ui::ConnectionPhase::Ready {
            revision: 10,
            version: "test".into(),
            pid: 1,
        };
        assert!(notes(&disconnected).is_empty());
    }

    #[test]
    fn a_source_line_is_named_without_its_disclosure_mark() {
        assert_eq!(
            source_line("memory facts/seed-1", false),
            (
                "▸ memory facts/seed-1".to_owned(),
                "memory facts/seed-1".to_owned()
            )
        );
        assert_eq!(
            source_line("memory facts/seed-1", true).0,
            "▾ memory facts/seed-1"
        );
    }

    #[test]
    fn the_recall_view_says_why_nothing_was_shown() {
        let record = serde_json::json!({"type":"session.recall.recorded","id":"rec_none","created":150,"data":{"key":"none","trigger":"prompt","methods":[],"outcome":"abstained","abstention":"out_of_budget","items":[],"elapsedMs":2,"injectedTokens":0}});
        let state = state_with_history(Read::Ready(vec![TranscriptNotice::Recall(
            std::sync::Arc::new(record),
        )]));
        match collect_recall(&state) {
            RecallState::Ready { entries, .. } => {
                assert_eq!(entries[0].title, "Nothing shown: no space");
            }
            other => panic!("expected a list, got {other:?}"),
        }
    }

    #[test]
    fn recall_rows_group_under_their_source_and_keep_the_withheld_toggle() {
        let row = |label: &str, value: &str| (label.to_owned(), value.to_owned());
        let (withheld, sources) = group_sources(vec![
            row("cue", "fonts"),
            row("", "Keep the composer anchored"),
            row("method", "semantic"),
            row("withheld", "1 withheld"),
        ]);
        assert_eq!(withheld, Some("1 withheld".into()));
        assert_eq!(
            sources,
            vec![
                (String::new(), vec![row("cue", "fonts")]),
                (
                    "Keep the composer anchored".into(),
                    vec![row("method", "semantic")]
                ),
            ]
        );
    }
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
            list: 0,
            notices,
            position: None,
        });
        state
    }

    #[test]
    fn collect_recall_binds_turns_counts_withheld_and_excludes_reasoning() {
        let state = state_with_history(Read::Ready(vec![TranscriptNotice::Recall(
            std::sync::Arc::new(sample_recall()),
        )]));
        match collect_recall(&state) {
            RecallState::Ready { entries, stale, .. } => {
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
        let state = state_with_history(Read::Ready(vec![TranscriptNotice::Recall(
            std::sync::Arc::new(sample_recall()),
        )]));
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
        let details = cx.debug_bounds("recall-details-rec_1").unwrap();
        let source = cx.debug_bounds("recall-source-rec_1#1").unwrap();
        assert_eq!(source.left(), details.left());
        assert!(source.size.width < details.size.width);
    }
}
