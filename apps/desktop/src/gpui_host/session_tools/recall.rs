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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::gpui_host) enum RecallPage {
    #[default]
    Newest,
    Oldest,
    Before(String),
    From(String),
}

type Listed<'a> = (
    usize,
    &'a std::sync::Arc<serde_json::Value>,
    &'a str,
    recall::Summary,
);

fn listed_receipt((index, notice): (usize, &TranscriptNotice)) -> Option<Listed<'_>> {
    let TranscriptNotice::Recall(record) = notice else {
        return None;
    };
    let id = record["id"].as_str().filter(|id| !id.is_empty())?;
    Some((index, record, id, recall::listed(record)?))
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
        left_out: bool,
        incomplete: bool,
        loading: bool,
        older: Option<RecallPage>,
        newer: Option<RecallPage>,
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

pub(super) fn collect_recall(state: &State, page: &RecallPage) -> RecallState {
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
    let left_out = crate::workspace::marked(notices, "olderLeftOut");
    let incomplete = crate::workspace::has_gap(notices);
    let loading = crate::workspace::marked(notices, "loading");
    let mut entries = Vec::new();
    let receipts = notices.partition_point(|notice| matches!(notice, TranscriptNotice::Recall(_)));
    let receipts = &notices[..receipts];
    let at = |id: &str| {
        receipts.iter().position(
            |notice| matches!(notice, TranscriptNotice::Recall(record) if record["id"] == id),
        )
    };
    let forward = match page {
        RecallPage::Oldest => Some(0),
        RecallPage::From(id) => at(id),
        RecallPage::Newest | RecallPage::Before(_) => None,
    };
    let listed = match forward {
        Some(start) => receipts
            .iter()
            .enumerate()
            .skip(start)
            .filter_map(listed_receipt)
            .take(LISTED)
            .collect::<Vec<_>>(),
        None => {
            let end = match page {
                RecallPage::Before(id) => at(id).unwrap_or(receipts.len()),
                _ => receipts.len(),
            };
            let mut listed = receipts[..end]
                .iter()
                .enumerate()
                .rev()
                .filter_map(listed_receipt)
                .take(LISTED)
                .collect::<Vec<_>>();
            listed.reverse();
            listed
        }
    };
    let older = listed
        .first()
        .filter(|first| {
            receipts[..first.0]
                .iter()
                .enumerate()
                .rev()
                .find_map(listed_receipt)
                .is_some()
        })
        .map(|first| RecallPage::Before(first.2.to_owned()));
    let newer = listed
        .last()
        .and_then(|last| {
            receipts
                .iter()
                .enumerate()
                .skip(last.0 + 1)
                .find_map(listed_receipt)
        })
        .map(|next| RecallPage::From(next.2.to_owned()));
    for (_, record, id, summary) in listed {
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
            older,
            newer,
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
    page: &RecallPage,
    buttons: &ToolControls,
) -> AnyElement {
    let palette = buttons.palette;
    let mut body = column().gap_3();

    let notice = |text: &'static str| {
        card(palette).child(crate::gpui_view::says(
            div()
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink)),
            gpui::Role::Status,
            text,
        ))
    };
    match collect_recall(state, page) {
        RecallState::Loading => {
            body = body.child(crate::gpui_view::says(
                card(palette),
                gpui::Role::Status,
                "Reading Cue & Recall history…",
            ));
        }
        RecallState::Failed(error) => {
            body = body.child(read_failed(&error, palette));
        }
        RecallState::Unloaded => {
            body = body.child(notice(
                "Refresh Session state to load Cue & Recall history.",
            ));
        }
        RecallState::Empty => {
            body = body.child(notice(
                "No Cue & Recall receipts are recorded for this Session.",
            ));
        }
        RecallState::Ready {
            entries,
            stale,
            left_out,
            incomplete,
            loading,
            older,
            newer,
        } => {
            for note in gap_notes(loading, incomplete, left_out) {
                body = body.child(
                    div()
                        .id(note)
                        .role(gpui::Role::Label)
                        .aria_label(crate::gpui_view::said(note))
                        .text_size(px(12.5))
                        .text_color(rgb(palette.secondary_ink))
                        .child(note),
                );
            }
            let total_injected: usize = entries.iter().map(|entry| entry.injected_count).sum();
            let total_withheld: usize = entries.iter().map(|entry| entry.withheld_count).sum();
            let paged = older.is_some() || newer.is_some();
            let session = state
                .chat
                .session
                .as_ref()
                .map_or_else(|| "Session".to_owned(), |row| view::safe_text(&row.title));
            body = body.child(
                column()
                    .pb_3()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(match (total_injected, paged) {
                                (1, false) => "1 source recalled".to_owned(),
                                (count, false) => format!("{count} sources recalled"),
                                (count, true) => {
                                    format!("{count} sources recalled on this page")
                                }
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

            if paged {
                let turn = |id: &str, label: &str, to: Option<RecallPage>| {
                    buttons.action_id(
                        id.into(),
                        label,
                        to.is_some(),
                        Event::RecallPage(to.unwrap_or_default()),
                    )
                };
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(turn(
                            "recall-oldest",
                            "Oldest",
                            older.as_ref().map(|_| RecallPage::Oldest),
                        ))
                        .child(turn("recall-older", "Older", older.clone()))
                        .child(turn("recall-newer", "Newer", newer.clone()))
                        .child(turn(
                            "recall-newest",
                            "Newest",
                            newer.as_ref().map(|_| RecallPage::Newest),
                        )),
                );
            }

            for entry in entries {
                let show_withheld = withheld_open.iter().any(|id| id == &entry.id);
                let mut item_card = column()
                    .gap_2()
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
                                    .child(heard_line(view::safe_text(&entry.title))),
                            ),
                    )
                    .child(
                        shell::mono()
                            .text_size(px(11.5))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(heard_line(view::safe_text(&entry.meta))),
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
                    let mut source = card(palette);
                    if !title.is_empty() {
                        let (text, name) = source_line(&title, open);
                        source = source.child(buttons.disclosure_id(
                            format!("recall-source-{key}"),
                            text,
                            name,
                            open,
                            Event::ToggleRecall(key),
                        ));
                    }
                    if open || title.is_empty() {
                        for (label, value) in rows {
                            source = source.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(crate::gpui_view::says(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.tertiary_ink)),
                                        gpui::Role::Label,
                                        view::safe_text(&label),
                                    ))
                                    .child(crate::gpui_view::says(
                                        shell::mono()
                                            .text_size(px(11.5))
                                            .text_color(rgb(palette.secondary_ink)),
                                        gpui::Role::Label,
                                        view::safe_text(&value),
                                    )),
                            );
                        }
                    }
                    details_col = details_col.child(source);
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
        let notes = |rows: Vec<TranscriptNotice>| match collect_recall(
            &state_with_history(Read::Ready(rows)),
            &RecallPage::Newest,
        ) {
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
            collect_recall(
                &state_with_history(Read::Ready(vec![marker("loading")])),
                &RecallPage::Newest
            ),
            RecallState::Loading
        );
    }

    #[test]
    fn the_sheet_tells_empty_unavailable_reconnected_and_other_sessions_apart() {
        let receipt = || TranscriptNotice::Recall(std::sync::Arc::new(sample_recall()));
        let read = |notices| collect_recall(&state_with_history(notices), &RecallPage::Newest);
        assert_eq!(read(Read::Ready(Vec::new())), RecallState::Empty);
        assert_eq!(read(Read::Loading), RecallState::Loading);
        assert_eq!(
            read(Read::Failed("connection closed".into())),
            RecallState::Failed("connection closed".into())
        );
        assert_eq!(read(Read::Unavailable), RecallState::Unloaded);
        let mut reconnected = state_with_history(Read::Ready(vec![receipt()]));
        reconnected.connection.generation = 3;
        assert_eq!(
            collect_recall(&reconnected, &RecallPage::Newest),
            RecallState::Unloaded
        );
        let mut other = state_with_history(Read::Ready(vec![receipt()]));
        other.chat.selected_session = Some("ses_2".into());
        assert_eq!(
            collect_recall(&other, &RecallPage::Newest),
            RecallState::Unloaded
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
        let notes = |state: &State| match collect_recall(state, &RecallPage::Newest) {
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
        assert!(listed(receipts(LISTED + 1).collect()).is_empty());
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
    fn the_sheet_of_a_long_session_reaches_every_entry_from_either_end() {
        let rows = |count: usize| {
            state_with_history(Read::Ready(
                (0..count)
                    .map(|index| {
                        let mut record = sample_recall();
                        record["id"] = format!("rec_{index:04}").into();
                        record["created"] = (index + 100).into();
                        TranscriptNotice::Recall(std::sync::Arc::new(record))
                    })
                    .collect(),
            ))
        };
        let read = |state: &State, page: &RecallPage| match collect_recall(state, page) {
            RecallState::Ready {
                entries,
                older,
                newer,
                left_out,
                ..
            } => {
                assert!(!left_out);
                let ids = entries
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect::<Vec<_>>();
                (ids, older, newer)
            }
            other => panic!("expected a list, got {other:?}"),
        };
        let ids = |range: std::ops::Range<usize>| {
            range
                .map(|index| format!("rec_{index:04}"))
                .collect::<Vec<_>>()
        };
        let state = rows(650);
        let (newest, older, newer) = read(&state, &RecallPage::Newest);
        assert_eq!(newest, ids(450..650));
        assert!(older.is_some() && newer.is_none());

        let (mut walked, older, mut newer) = read(&state, &RecallPage::Oldest);
        assert_eq!(walked, ids(0..200));
        assert!(older.is_none());
        while let Some(page) = newer {
            let (next, _, after) = read(&state, &page);
            walked.extend(next);
            newer = after;
        }
        assert_eq!(walked, ids(0..650));

        let (mut walked, mut older, _) = read(&state, &RecallPage::Newest);
        while let Some(page) = older {
            let (previous, before, _) = read(&state, &page);
            walked.splice(0..0, previous);
            older = before;
        }
        assert_eq!(walked, ids(0..650));

        let held = read(&state, &RecallPage::Newest).1.unwrap();
        assert_eq!(read(&rows(650), &held).0, ids(250..450));
        assert_eq!(read(&rows(651), &held).0, ids(250..450));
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
        match collect_recall(&state, &RecallPage::Newest) {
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
    fn recall_receipt_versions_keep_provenance_and_passage_identity_in_the_copy() {
        let records = [1, 2].map(|version| crate::ui_state_tests::recall_receipt("ses_1", version));
        let state = state_with_history(Read::Ready(crate::workspace::transcript_notices(&records)));
        let RecallState::Ready { entries, .. } = collect_recall(&state, &RecallPage::Newest) else {
            panic!("missing canonical Recall history");
        };
        assert_eq!(entries.len(), 2);
        for entry in entries {
            assert_eq!(entry.turn_message_id.as_deref(), Some("u1"));
            let copied = format_copy_text(&entry, false);
            assert!(copied.contains("source: facts/writer @ r3"));
            assert!(copied.contains("relevance: bm25 1.5 · semantic 0.25 · rrf 0.03 · rank 1"));
            assert!(!copied.contains("SECRET REASONING TEXT"));
            for (label, value) in [
                ("source ranks", "bm25 4 · semantic 1"),
                ("decision", "fused"),
                ("passage", "bytes 24..79"),
                ("chunk", "e".repeat(64).as_str()),
                ("digest", "a".repeat(64).as_str()),
            ] {
                let prefix = format!("{label}: ");
                let actual = copied.lines().find_map(|line| line.strip_prefix(&prefix));
                assert_eq!(
                    actual,
                    (entry.id == "evt_recall_2").then_some(value),
                    "{label}"
                );
            }
        }
    }

    #[test]
    fn collect_recall_binds_turns_counts_withheld_and_excludes_reasoning() {
        let state = state_with_history(Read::Ready(vec![TranscriptNotice::Recall(
            std::sync::Arc::new(sample_recall()),
        )]));
        match collect_recall(&state, &RecallPage::Newest) {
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
            collect_recall(&state_with_history(Read::Loading), &RecallPage::Newest),
            RecallState::Loading
        );
        assert_eq!(
            collect_recall(
                &state_with_history(Read::Ready(Vec::new())),
                &RecallPage::Newest
            ),
            RecallState::Empty
        );
    }

    #[gpui::test]
    fn an_unreadable_recall_history_is_read_out(cx: &mut gpui::TestAppContext) {
        let state = state_with_history(Read::Failed(
            "The Cue & Recall history could not be read".into(),
        ));
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::gpui_view::spoken_log::take();
                render(
                    &self.state,
                    &[],
                    &[],
                    &RecallPage::Newest,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        crate::gpui_view::spoken_log::take();
        let (view, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        let names = crate::gpui_view::spoken_log::names();
        for text in ["Read failed", "The Cue & Recall history could not be read"] {
            assert!(names.iter().any(|name| name == text), "{names:?}");
        }
        let statuses = [
            (
                Read::Unavailable,
                "Refresh Session state to load Cue & Recall history.",
            ),
            (Read::Loading, "Reading Cue & Recall history…"),
            (
                Read::Ready(Vec::new()),
                "No Cue & Recall receipts are recorded for this Session.",
            ),
        ];
        let labels = statuses.each_ref().map(|(_, label)| *label);
        for (notices, text) in statuses {
            view.update(cx, |panel, cx| {
                panel.state = state_with_history(notices);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(crate::gpui_view::spoken_log::names(), [text]);
        }
        view.update(cx, |panel, cx| {
            panel.state = state_with_history(Read::Ready(vec![
                TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({"loading": true}))),
                TranscriptNotice::Recall(std::sync::Arc::new(sample_recall())),
            ]));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("recall-card-rec_1").is_some());
        let names = crate::gpui_view::spoken_log::names();
        assert!(
            names
                .iter()
                .any(|name| name == "Older recalls are still loading."),
            "{names:?}"
        );
        assert!(
            names.iter().all(|name| !labels.contains(&name.as_str())),
            "{names:?}"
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
                    &RecallPage::Newest,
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
        assert_eq!(source.left(), details.left() + px(17.));
        assert!(source.size.width < details.size.width);
    }

    #[gpui::test]
    fn recall_entries_are_heard_with_their_values(cx: &mut gpui::TestAppContext) {
        let state = state_with_history(Read::Ready(vec![TranscriptNotice::Recall(
            std::sync::Arc::new(sample_recall()),
        )]));
        struct View {
            state: State,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::gpui_view::spoken_log::take();
                render(
                    &self.state,
                    &["rec_1".into()],
                    &[],
                    &RecallPage::Newest,
                    &ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(|_| {}),
                    },
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { state });
        cx.run_until_parked();
        let names = crate::gpui_view::spoken_log::names();
        assert!(
            names
                .iter()
                .any(|name| name.contains("matched Geist weight")),
            "{names:?}"
        );
    }
}
