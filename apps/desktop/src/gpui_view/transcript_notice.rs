use super::*;
use ui::TranscriptNotice;
use ycoding_client::recall;

pub(super) fn window_floor(messages: &[ui::Message], has_older_history: bool) -> Option<f64> {
    if let Some((index, compaction)) = messages.iter().enumerate().rev().find(|(_, message)| {
        message
            .compaction()
            .is_some_and(|item| item.status == "completed")
    }) {
        if compaction.created > 0 {
            return Some(compaction.created as f64);
        }
        if let Some(first_after) = messages[index + 1..]
            .iter()
            .find(|message| message.compaction().is_none() && message.created > 0)
        {
            return Some(first_after.created as f64);
        }
    }
    if has_older_history {
        return messages
            .iter()
            .find(|message| message.compaction().is_none() && message.created > 0)
            .map(|message| message.created as f64);
    }
    None
}

pub(super) fn placements<'a>(
    messages: &[ui::Message],
    records: &'a [TranscriptNotice],
) -> Vec<Vec<&'a TranscriptNotice>> {
    placements_with_floor(messages, records, None)
}

pub(super) fn placements_with_floor<'a>(
    messages: &[ui::Message],
    records: &'a [TranscriptNotice],
    floor: Option<f64>,
) -> Vec<Vec<&'a TranscriptNotice>> {
    let mut rows = vec![Vec::new(); messages.len() + 1];
    let mut records = records
        .iter()
        .filter_map(|record| {
            let (created, id) = match record {
                TranscriptNotice::Recall(record) => {
                    (record["created"].as_f64()?, record["id"].as_str()?)
                }
                TranscriptNotice::Lifecycle(step) => (step.created, step.id.as_str()),
            };
            if floor.is_some_and(|min| created < min) {
                return None;
            }
            Some((created, id, record))
        })
        .collect::<Vec<_>>();
    records.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let mut next = 0;
    for (created, _, record) in records {
        while messages
            .get(next)
            .is_some_and(|message| message.created as f64 <= created)
        {
            next += 1;
        }
        rows[next].push(record);
    }
    rows
}

#[derive(Default)]
struct Disclosure {
    open: bool,
    withheld: bool,
}

#[derive(IntoElement)]
pub(super) struct Row {
    key: SharedString,
    id: String,
    title: String,
    meta: String,
    notice: TranscriptNotice,
}

impl Row {
    pub(super) fn new(session: &str, notice: &TranscriptNotice) -> Option<Self> {
        let (kind, id, title, meta) = match notice {
            TranscriptNotice::Recall(record) => {
                let summary = recall::summary(record)?;
                (
                    "recall",
                    record["id"].as_str()?,
                    summary.title,
                    summary.meta,
                )
            }
            TranscriptNotice::Lifecycle(step) => (
                "lifecycle",
                step.id.as_str(),
                step.title().into(),
                step.metadata(),
            ),
        };
        Some(Self {
            key: format!("{kind}-{session}-{id}").into(),
            id: id.into(),
            title,
            meta,
            notice: notice.clone(),
        })
    }
}

impl RenderOnce for Row {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.key.clone(), cx, |_, _| Disclosure::default());
        let open = state.read(cx).open;
        let withheld = state.read(cx).withheld;
        let palette = frame_palette();
        let (muted, edge) = (palette.secondary_ink, palette.divider);
        let title = crate::view::safe_text(&self.title);
        let label = format!("{title} · {}", self.meta);
        let is_recall = matches!(self.notice, TranscriptNotice::Recall(_));
        let toggle = state.clone();
        let header = summary_header(title, &self.meta, open, muted)
            .id("notice-summary")
            .debug_selector(|| {
                if is_recall {
                    "recall-summary".into()
                } else {
                    format!("lifecycle-summary-{}", self.id)
                }
            })
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .focus_visible(|style| style.underline())
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                toggle.update(cx, |state, cx| {
                    state.open = !state.open;
                    cx.notify();
                })
            });
        let mut row = div()
            .id(self.key)
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(rgb(edge))
            .child(header);
        if open {
            let mut detail = div().flex().flex_col().min_w_0().gap_1().px_3().pb_2();
            let details: Vec<(String, String)> = match &self.notice {
                TranscriptNotice::Recall(record) => recall::details(record, withheld)
                    .into_iter()
                    .map(|item| (item.label, item.value))
                    .collect(),
                TranscriptNotice::Lifecycle(step) => step
                    .details()
                    .into_iter()
                    .map(|(label, value)| (label.into(), value))
                    .collect(),
            };
            for (label, value) in details {
                let value = crate::view::safe_text(&value);
                if is_recall && label == "withheld" {
                    let mouse = state.clone();
                    detail = detail.child(
                        div()
                            .id("recall-withheld")
                            .debug_selector(|| "recall-withheld".into())
                            .role(Role::Button)
                            .aria_label(value.clone())
                            .aria_expanded(withheld)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.underline())
                            .cursor_pointer()
                            .text_color(rgb(muted))
                            .child(value)
                            .on_click(move |_, _, cx| {
                                mouse.update(cx, |state, cx| {
                                    state.withheld = !state.withheld;
                                    cx.notify();
                                })
                            }),
                    );
                } else {
                    let line = if label.is_empty() {
                        value.clone()
                    } else {
                        format!("{label}: {value}")
                    };
                    detail = detail.child(
                        div()
                            .min_w_0()
                            .debug_selector(|| {
                                if is_recall {
                                    format!("recall-detail-{value}")
                                } else {
                                    format!("lifecycle-detail-{}-{line}", self.id)
                                }
                            })
                            .child(line),
                    );
                }
            }
            row = row.child(detail);
        }
        row
    }
}

fn summary_header(title: String, meta: &str, open: bool, muted: u32) -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_2()
        .py_1()
        .child(
            div()
                .flex_none()
                .text_color(rgb(muted))
                .child(if open { "▾" } else { "▸" }),
        )
        .child(
            div()
                .debug_selector(|| "recall-title".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title),
        )
        .when(!meta.is_empty(), |header| {
            header.child(
                div()
                    .debug_selector(|| "recall-metadata".into())
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(rgb(muted))
                    .child(meta.to_owned()),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput, TestAppContext,
        VisualTestContext, px, size,
    };
    use serde_json::{Value, json};

    struct Conversation(ui::State, super::super::TranscriptUi);
    impl Render for Conversation {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(super::super::transcript(
                    &self.0,
                    crate::presentation::Presentation::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(|_| {}),
                    Rc::new(|_, _, _, _| {}),
                    &self.1,
                ))
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        });
        cx.run_until_parked();
    }

    fn conversation(messages: Vec<ui::Message>, records: Vec<Value>) -> ui::State {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.session = Some(ui::SessionRow {
            id: "ses_fixture".into(),
            title: "Test".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: messages,
        });
        state.chat.transcript_history = Some(ui::TranscriptHistory {
            session_id: "ses_fixture".into(),
            revision: 4,
            generation: 0,
            notices: ui::Read::Ready(crate::workspace::transcript_notices(&records)),
        });
        state
    }

    #[test]
    fn recall_rows_follow_same_time_messages_and_precede_next_turn() {
        let message = |id, created| ui::Message {
            id: format!("msg_{id}"),
            created,
            streaming: false,
            author: String::new(),
            text: String::new(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
        };
        let messages = [
            message(1, 10),
            message(2, 30),
            message(3, 20),
            message(4, 30),
            message(5, 40),
        ];
        let rows = [
            json!({"id":"tail","created":40}),
            json!({"id":"b","created":10}),
            json!({"id":"after-tied-messages","created":30}),
            json!({"id":"a","created":10}),
            json!({"id":"before-first-later-message","created":21}),
            json!({"id":"first","created":0}),
            json!({"id":"before-last-message","created":35}),
        ];
        let rows = rows.map(TranscriptNotice::Recall);
        let groups = placements(&messages, &rows)
            .into_iter()
            .map(|records| {
                records
                    .into_iter()
                    .map(|notice| match notice {
                        TranscriptNotice::Recall(record) => record["id"].as_str().unwrap(),
                        _ => panic!("expected recall fixture"),
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            groups,
            [
                vec!["first"],
                vec!["a", "b", "before-first-later-message"],
                vec![],
                vec![],
                vec!["after-tied-messages", "before-last-message"],
                vec!["tail"],
            ]
        );
    }

    #[test]
    fn pre_compaction_and_unpaged_notices_are_excluded_by_window_floor() {
        let compaction = ui::Message {
            id: "msg_cmp".into(),
            created: 500,
            streaming: false,
            author: String::new(),
            text: String::new(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![ui::MessagePart::Compaction(ui::Compaction {
                status: "completed".into(),
                job_id: Some("cmp_8".into()),
                failure_code: None,
                trigger: Some("auto".into()),
                metrics: None,
            })],
        };
        let step = ui::Message {
            id: "msg_step".into(),
            created: 600,
            streaming: false,
            author: "GSD".into(),
            text: String::new(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
        };
        let rows = [
            TranscriptNotice::Recall(json!({"id": "pre", "created": 100})),
            TranscriptNotice::Recall(json!({"id": "post", "created": 550})),
        ];
        let messages = [compaction, step.clone()];
        let floor = window_floor(&messages, false);
        assert_eq!(floor, Some(500.0));
        let groups: Vec<Vec<&str>> = placements_with_floor(&messages, &rows, floor)
            .into_iter()
            .map(|slot| {
                slot.into_iter()
                    .map(|notice| match notice {
                        TranscriptNotice::Recall(record) => record["id"].as_str().unwrap(),
                        _ => panic!("expected recall"),
                    })
                    .collect()
            })
            .collect();
        assert_eq!(groups, [vec![], vec!["post"], vec![]]);
        assert_eq!(window_floor(&[step], true), Some(600.0));
    }

    #[gpui::test]
    fn recall_row_shrinks_title_keeps_metadata_and_discloses_only_current_session(
        cx: &mut TestAppContext,
    ) {
        let items = [
            json!({"id":"extended-memory-title".repeat(20),"kind":"memory","stage":"injected","method":"exact","source":{"id":"guide","revision":"revision"}}),
            json!({"id":"undelivered-guide","kind":"memory","stage":"selected","method":"bm25","source":{"id":"another","revision":"revision"}}),
        ];
        let state = conversation(
            vec![],
            vec![
                json!({"type":"session.recall.recorded","id":"recall_fixture","created":1,"data":{"key":"recall-fixture","methods":["exact","bm25"],"outcome":"injected","trigger":"prompt","items":items,"elapsedMs":7,"injectedTokens":8}}),
            ],
        );
        let (view, cx) = cx.add_window_view(move |_, _| Conversation(state, Default::default()));
        let viewport = size(px(300.), px(1000.));
        cx.simulate_resize(viewport);
        let header = cx.debug_bounds("recall-summary").unwrap();
        let title = cx.debug_bounds("recall-title").unwrap();
        let metadata = cx.debug_bounds("recall-metadata").unwrap();
        assert!(title.right() <= metadata.left() && metadata.right() <= header.right());
        assert_eq!(title.size.height, metadata.size.height);
        assert!(cx.debug_bounds("recall-withheld").is_none());
        cx.update(|window, cx| window.focus_next(cx));
        for key in ["enter", "space"] {
            press(cx, key);
            assert!(
                cx.debug_bounds("recall-withheld").is_some(),
                "{key} should open the focused recall row"
            );
            press(cx, key);
            assert!(
                cx.debug_bounds("recall-withheld").is_none(),
                "{key} should close the focused recall row"
            );
        }
        cx.simulate_click(header.center(), Default::default());
        let withheld = cx.debug_bounds("recall-withheld").unwrap();
        assert!(
            cx.debug_bounds("recall-detail-memory undelivered-guide")
                .is_none()
        );
        assert!(withheld.bottom() <= viewport.height);
        cx.simulate_click(withheld.center(), Default::default());
        assert!(
            cx.debug_bounds("recall-detail-memory undelivered-guide")
                .is_some(),
            "clicking the withheld disclosure at {withheld:?} should show the item"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.0.chat.session.as_mut().unwrap().id = "ses_other".into();
                cx.notify();
            })
        });
        assert!(cx.debug_bounds("recall-summary").is_none());
    }

    #[gpui::test]
    fn lifecycle_notices_interleave_with_recall_and_optionally_show_details(
        cx: &mut TestAppContext,
    ) {
        let message = |id: &str, created| ui::Message {
            id: id.into(),
            created,
            streaming: false,
            author: "You".into(),
            text: "Message".into(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
        };
        let lifecycle = |id, created, step, decision, basis| json!({"type":"session.lifecycle.recorded","id":id,"created":created,"data":{"sessionID":"ses_fixture","step":step,"decision":decision,"basis":basis,"recovery":true,"recalled":false}});
        let records = vec![
            lifecycle("b", 1, 1, "recover", "unsettled"),
            lifecycle("resolved", 8, 1, "recover", "unsettled"),
            lifecycle("resolved", 9, 1, "complete", "answered"),
            lifecycle("continued", 13, 2, "continue", "tool_results"),
            lifecycle("b", 10, 3, "recover", "silent"),
            lifecycle("ending", 80, 4, "complete", "truncated"),
            json!({"type":"session.harness.proposed","id":"proposed","created":15,"data":{"candidates":2}}),
            json!({"type":"session.recall.recorded","id":"a","created":10,"data":{"key":"recall-a","outcome":"injected","trigger":"prompt","methods":["exact"],"items":[{"id":"guide","kind":"memory","stage":"injected","method":"exact","source":{"id":"guide","revision":"r1"}}],"elapsedMs":7,"injectedTokens":8}}),
        ];
        let state = conversation(
            vec![message("msg_first", 10), message("msg_second", 40)],
            records,
        );
        let (_, cx) = cx.add_window_view(move |_, _| Conversation(state, Default::default()));
        let restart = cx
            .debug_bounds("lifecycle-summary-b")
            .expect("recovery row");
        assert!(
            cx.debug_bounds("transcript-4-msg_first").unwrap().bottom()
                <= cx.debug_bounds("recall-summary").unwrap().top()
        );
        assert!(cx.debug_bounds("recall-summary").unwrap().bottom() <= restart.top());
        assert!(restart.bottom() <= cx.debug_bounds("transcript-4-msg_second").unwrap().top());
        assert!(
            cx.debug_bounds("transcript-4-msg_second").unwrap().bottom()
                <= cx.debug_bounds("lifecycle-summary-ending").unwrap().top()
        );
        for hidden in [
            "lifecycle-summary-resolved",
            "lifecycle-summary-continued",
            "lifecycle-summary-proposed",
            "lifecycle-detail-b-step: 3",
        ] {
            assert!(cx.debug_bounds(hidden).is_none());
        }
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
        });
        press(cx, "enter");
        for visible in [
            "lifecycle-detail-b-step: 3",
            "lifecycle-detail-b-decision: recover",
            "lifecycle-detail-b-ending: no reply",
            "lifecycle-detail-b-recovery step: yes",
            "lifecycle-detail-b-recall injected: no",
        ] {
            assert!(cx.debug_bounds(visible).is_some(), "{visible}");
        }
        assert!(cx.debug_bounds("lifecycle-detail-b-step: 1").is_none());
        assert!(cx.debug_bounds("lifecycle-detail-ending-step: 4").is_none());
        press(cx, "space");
        assert!(cx.debug_bounds("lifecycle-detail-b-step: 3").is_none());
    }
}
