#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    presentation::{Grouping, Presentation},
    ui::{self, Intent},
};

type Saved = (u64, String, String, String);
struct Transcript {
    state: ui::State,
    saved: Rc<RefCell<Vec<Saved>>>,
    grouping: Grouping,
    interaction: gpui_view::TranscriptUi,
}
impl Render for Transcript {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let saved = self.saved.clone();
        gpui_view::transcript(
            &self.state,
            Presentation {
                thinking: true,
                grouping: self.grouping,
                ..Default::default()
            },
            ycoding_desktop::presentation::shell_palette("dark", true),
            false,
            Rc::new(|_: Intent| {}),
            Rc::new(move |revision, session, message, digest| {
                saved
                    .borrow_mut()
                    .push((revision, session, message, digest))
            }),
            &self.interaction,
        )
    }
}

#[gpui::test]
fn transcript_loading_and_failure_have_visible_recovery(cx: &mut TestAppContext) {
    let mut state = interactive_state(vec![]);
    state.chat.transcript = ui::Read::Loading;
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Interactive {
        state,
        actions: output,
        interaction: Default::default(),
    });
    assert!(cx.debug_bounds("transcript-loading").is_some());
    view.update(cx, |view, cx| {
        view.state.chat.transcript = ui::Read::Failed("Snapshot unavailable".into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("transcript-loading").is_none());
    let retry = cx.debug_bounds("transcript-retry").unwrap();
    cx.simulate_click(retry.center(), Default::default());
    assert_eq!(actions.borrow().as_slice(), &[Intent::Refresh]);
}

#[gpui::test]
fn assistant_markdown_renders_table_and_code(cx: &mut TestAppContext) {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/reasoning-markdown-journey.json")).unwrap();
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::Message {
            id: "msg_markdown".into(),
            created: 1,
            streaming: false,
            author: "Assistant".into(),
            text: format!(
                "{}\n\n| Name | Value |\n| --- | --- |\n| One | Two |",
                fixture["source"].as_str().unwrap()
            ),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }],
    });
    let (_, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: Rc::default(),
        grouping: Grouping::Auto,
        interaction: Default::default(),
    });
    assert!(
        cx.debug_bounds("transcript-4-msg_markdown-0-4-copy")
            .is_some()
    );
    assert!(cx.debug_bounds("Assistant table").is_some());
}

#[gpui::test]
fn transcript_text_can_be_selected_and_copied(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::Message {
            id: "msg_example".into(),
            created: 1,
            streaming: false,
            author: "Assistant".into(),
            text: "First line\nSecond line é".into(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }],
    });
    {
        let (_, cx) = cx.add_window_view(move |_, _| Transcript {
            state,
            saved: Rc::default(),
            grouping: Grouping::Auto,
            interaction: Default::default(),
        });
        let text = cx.debug_bounds("transcript-4-msg_example-0-0").unwrap();
        cx.simulate_click(text.center(), Default::default());
        cx.simulate_keystrokes("cmd-a cmd-c");
    }
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("First line\nSecond line é")
    );
}

#[gpui::test]
fn saving_a_transcript_attachment_preserves_its_owner_and_digest(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.session = Some(ui::SessionRow {
        id: "ses_example".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::Message {
            id: "msg_example".into(),
            created: 1,
            streaming: false,
            author: "You".into(),
            text: "text".into(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![ui::MessagePart::Attachment {
                name: "file.txt".into(),
                mime: "text/plain".into(),
                digest: "digest".into(),
                bytes: 12,
            }],
            rating: None,
        }],
    });
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: output,
        grouping: Grouping::Auto,
        interaction: Default::default(),
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        &*saved.borrow(),
        &[(
            4,
            "ses_example".into(),
            "msg_example".into(),
            "digest".into()
        )]
    );
}

#[gpui::test]
fn transcript_tool_disclosures_follow_grouping_and_expand_from_keyboard(cx: &mut TestAppContext) {
    for grouping in [Grouping::Auto, Grouping::Separate] {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: vec![ui::Message {
                id: "msg_tools".into(),
                created: 1,
                streaming: false,
                author: "Assistant".into(),
                text: String::new(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: ["one", "two"]
                    .into_iter()
                    .map(|name| ui::MessagePart::Tool {
                        id: format!("call_{name}"),
                        name: name.into(),
                        status: "completed".into(),
                        input: "{}".into(),
                        content: vec![format!("Evidence from {name}")],
                        executed: None,
                        time: ui::ToolTime::default(),
                        structured: None,
                        result: None,
                        error: None,
                    })
                    .collect(),
                rating: None,
            }],
        });
        let (_, cx) = cx.add_window_view(move |_, _| Transcript {
            state,
            saved: Rc::default(),
            grouping,
            interaction: Default::default(),
        });
        assert!(
            cx.debug_bounds("tools-session-msg_tools-0-summary")
                .is_some()
        );
        assert_eq!(
            cx.debug_bounds("tools-session-msg_tools-1-summary")
                .is_some(),
            grouping == Grouping::Separate,
        );
        assert!(
            cx.debug_bounds("tools-session-msg_tools-0-evidence")
                .is_none()
        );
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(
            cx.debug_bounds("tools-session-msg_tools-0-evidence")
                .is_some()
        );
        cx.simulate_keystrokes("space");
        assert!(
            cx.debug_bounds("tools-session-msg_tools-0-evidence")
                .is_none()
        );
    }
}

#[gpui::test]
fn user_messages_and_outbox_render_right_aligned_bubbles_with_delivery_indicators(
    cx: &mut TestAppContext,
) {
    struct AnimatedTranscript {
        state: ui::State,
        animate: bool,
        interaction: gpui_view::TranscriptUi,
    }
    impl Render for AnimatedTranscript {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui_view::transcript(
                &self.state,
                Presentation {
                    animations: self.animate,
                    ..Default::default()
                },
                ycoding_desktop::presentation::shell_palette("dark", true),
                self.animate,
                Rc::new(|_: Intent| {}),
                Rc::new(|_, _, _, _| {}),
                &self.interaction,
            )
        }
    }

    for animate in [false, true] {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: vec![
                ui::Message {
                    id: "msg_read".into(),
                    created: 1,
                    streaming: false,
                    author: "You".into(),
                    text: "Read prompt".into(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Read,
                    parts: vec![ui::MessagePart::Text("Read prompt".into())],
                    rating: None,
                },
                ui::Message {
                    id: "msg_sent".into(),
                    created: 2,
                    streaming: false,
                    author: "You".into(),
                    text: "Sent prompt".into(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![ui::MessagePart::Text("Sent prompt".into())],
                    rating: None,
                },
            ],
        });
        state.chat.outbox = vec![ui::OutboxMessage {
            id: "msg_sending".into(),
            session_id: "ses_1".into(),
            text: "Queued prompt".into(),
            status: ui::DeliveryStatus::Sending,
        }];
        let (_, cx) = cx.add_window_view(move |_, _| AnimatedTranscript {
            state,
            animate,
            interaction: Default::default(),
        });
        assert!(cx.debug_bounds("user-bubble-msg_read").is_some());
        assert!(cx.debug_bounds("delivery-read-msg_read").is_some());
        assert!(cx.debug_bounds("user-bubble-msg_sent").is_some());
        assert!(cx.debug_bounds("delivery-sent-msg_sent").is_some());
        assert!(cx.debug_bounds("user-bubble-msg_sending").is_some());
        assert!(cx.debug_bounds("delivery-sending-msg_sending").is_some());
    }

    let mut offline = ui::State::default();
    offline.connection.phase = ui::ConnectionPhase::Reconnecting;
    offline.chat.outbox = vec![ui::OutboxMessage {
        id: "msg_offline".into(),
        session_id: "ses_1".into(),
        text: "Offline prompt".into(),
        status: ui::DeliveryStatus::Sending,
    }];
    let (_, cx) = cx.add_window_view(move |_, _| AnimatedTranscript {
        state: offline,
        animate: false,
        interaction: Default::default(),
    });
    assert!(cx.debug_bounds("user-bubble-msg_offline").is_some());
    assert!(cx.debug_bounds("delivery-sending-msg_offline").is_some());
}

#[gpui::test]
fn transcript_retains_content_and_expanded_disclosure_across_reconnect_and_revalidation(
    cx: &mut TestAppContext,
) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.selected_session = Some("ses_reconnect".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_reconnect".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![
            ui::Message {
                id: "msg_user".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Prompt".into(),
                from_user: true,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Attachment {
                    name: "note.txt".into(),
                    mime: "text/plain".into(),
                    digest: "dig1".into(),
                    bytes: 4,
                }],
                rating: None,
            },
            ui::Message {
                id: "msg_tools".into(),
                created: 2,
                streaming: false,
                author: "Assistant".into(),
                text: String::new(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Tool {
                    id: "call_1".into(),
                    name: "read".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec!["Tool output".into()],
                    executed: None,
                    time: ui::ToolTime::default(),
                    structured: None,
                    result: None,
                    error: None,
                }],
                rating: None,
            },
        ],
    });
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: output,
        grouping: Grouping::Auto,
        interaction: Default::default(),
    });

    let summary = cx
        .debug_bounds("tools-ses_reconnect-msg_tools-0-summary")
        .expect("session-keyed tool disclosure summary");
    cx.simulate_click(summary.center(), Default::default());
    assert!(
        cx.debug_bounds("tools-ses_reconnect-msg_tools-0-evidence")
            .is_some()
    );

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.state.connection.phase = ui::ConnectionPhase::Reconnecting;
            cx.notify();
        });
    });
    assert!(
        cx.debug_bounds("tools-ses_reconnect-msg_tools-0-evidence")
            .is_some()
    );
    let save_btn = cx
        .debug_bounds("save-msg_user-dig1")
        .expect("attachment save button stays mounted while reconnecting");
    cx.simulate_click(save_btn.center(), Default::default());
    assert!(saved.borrow().is_empty());

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 5,
                version: "test".into(),
                pid: 1,
            };
            cx.notify();
        });
    });
    assert!(
        cx.debug_bounds("tools-ses_reconnect-msg_tools-0-evidence")
            .is_some()
    );
    let save_btn = cx
        .debug_bounds("save-msg_user-dig1")
        .expect("attachment save button stays mounted during revalidation");
    cx.simulate_click(save_btn.center(), Default::default());
    assert!(saved.borrow().is_empty());

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            if let ui::Read::Ready(transcript) = &mut view.state.chat.transcript {
                transcript.revision = 5;
            }
            cx.notify();
        });
    });
    assert!(
        cx.debug_bounds("tools-ses_reconnect-msg_tools-0-evidence")
            .is_some()
    );
    let save_btn = cx.debug_bounds("save-msg_user-dig1").unwrap();
    cx.simulate_click(save_btn.center(), Default::default());
    assert_eq!(saved.borrow().len(), 1);
    assert_eq!(saved.borrow()[0].0, 5);
}

struct Interactive {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
    interaction: gpui_view::TranscriptUi,
}

impl Render for Interactive {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::transcript(
            &self.state,
            Presentation::default(),
            ycoding_desktop::presentation::shell_palette("dark", true),
            false,
            Rc::new(move |intent: Intent| actions.borrow_mut().push(intent)),
            Rc::new(|_, _, _, _| {}),
            &self.interaction,
        )
    }
}

fn message(id: &str, from_user: bool, text: &str) -> ui::Message {
    ui::Message {
        id: id.into(),
        created: 1,
        streaming: false,
        author: if from_user { "You" } else { "Assistant" }.into(),
        text: text.into(),
        from_user,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![],
        rating: None,
    }
}

fn interactive_state(messages: Vec<ui::Message>) -> ui::State {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: messages,
    });
    state
}

fn mount(
    cx: &mut TestAppContext,
    state: ui::State,
) -> (Rc<RefCell<Vec<Intent>>>, gpui::VisualTestContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, window) = cx.add_window_view(move |_, _| Interactive {
        state,
        actions: output,
        interaction: Default::default(),
    });
    (actions, window.clone())
}

#[gpui::test]
fn select_all_copies_canonical_markdown_across_messages_tables_and_code(cx: &mut TestAppContext) {
    let reply =
        "Intro **bold** text\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nfn main() {}\n```";
    let state = interactive_state(vec![
        message("msg_q", true, "Question here"),
        message("msg_a", false, reply),
    ]);
    let (_, mut window) = mount(cx, state);
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let text = window.debug_bounds("transcript-4-msg_q-0").unwrap();
    window.simulate_click(
        gpui::point(text.origin.x + gpui::px(4.), text.center().y),
        Default::default(),
    );
    window.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(
            "Question here\n\nIntro **bold** text\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nfn main() {}\n```"
        )
    );
}

#[gpui::test]
fn long_table_cells_stay_inside_their_columns(cx: &mut TestAppContext) {
    let table = "| Task | Route | Scope |\n| --- | --- | --- |\n| Layout and composer checks | A fairly long model name and route | Check both views and the composer |";
    let (_, mut window) = mount(cx, interactive_state(vec![message("msg_t", false, table)]));
    window.simulate_resize(gpui::size(gpui::px(640.), gpui::px(700.)));
    let first = window.debug_bounds("transcript-4-msg_t-0-0-1-0").unwrap();
    let second = window.debug_bounds("transcript-4-msg_t-0-0-1-1").unwrap();
    let third = window.debug_bounds("transcript-4-msg_t-0-0-1-2").unwrap();
    assert!(first.right() <= second.left() && second.right() <= third.left());
}

#[gpui::test]
fn dragging_inside_one_table_copies_only_the_selected_cells(cx: &mut TestAppContext) {
    let table = "| A | B |\n| --- | --- |\n| one | two |";
    let (_, mut window) = mount(cx, interactive_state(vec![message("msg_t", false, table)]));
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let first = window.debug_bounds("transcript-4-msg_t-0-0-1-0").unwrap();
    let second = window.debug_bounds("transcript-4-msg_t-0-0-1-1").unwrap();
    let start = gpui::point(first.origin.x + gpui::px(1.), first.center().y);
    let end = gpui::point(second.origin.x + gpui::px(200.), second.center().y);
    window.simulate_mouse_down(start, gpui::MouseButton::Left, Default::default());
    window.simulate_mouse_move(end, gpui::MouseButton::Left, Default::default());
    window.simulate_mouse_up(end, gpui::MouseButton::Left, Default::default());
    window.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("one\ttwo")
    );
}

#[gpui::test]
fn clicking_a_reply_opens_no_overlay_and_its_copy_icon_copies_markdown(cx: &mut TestAppContext) {
    let (_, mut window) = mount(
        cx,
        interactive_state(vec![reply("msg_a", "**Hello** world", None)]),
    );
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let text = window.debug_bounds("transcript-4-msg_a-0-0").unwrap();
    window.simulate_click(
        gpui::point(text.origin.x + gpui::px(4.), text.center().y),
        Default::default(),
    );
    assert!(window.debug_bounds("message-overlay").is_none());
    let copy = window.debug_bounds("message-copy-msg_a").unwrap();
    assert!(copy.top() >= text.bottom());
    window.simulate_click(copy.center(), Default::default());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("**Hello** world")
    );
    assert!(window.debug_bounds("message-overlay").is_none());
}

#[gpui::test]
fn a_user_bubble_carries_its_copy_icon_beside_the_receipt(cx: &mut TestAppContext) {
    let (_, mut window) = mount(
        cx,
        interactive_state(vec![message("msg_q", true, "Question here")]),
    );
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let bubble = window.debug_bounds("user-bubble-msg_q").unwrap();
    window.simulate_click(bubble.center(), Default::default());
    assert!(window.debug_bounds("message-overlay").is_none());
    let copy = window.debug_bounds("message-copy-msg_q").unwrap();
    let receipt = window.debug_bounds("delivery-sent-msg_q").unwrap();
    assert!(copy.top() >= bubble.bottom());
    assert!(copy.right() <= receipt.left());
    assert!((copy.center().y - receipt.center().y).abs() <= gpui::px(2.));
    window.simulate_click(copy.center(), Default::default());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Question here")
    );
}

#[gpui::test]
fn queued_prompts_show_undo_and_edit_icons_and_undo_uses_the_pending_remove_intent(
    cx: &mut TestAppContext,
) {
    let mut state = interactive_state(vec![
        message("msg_queued", true, "queued prompt"),
        message("msg_sent", true, "sent prompt"),
    ]);
    state.chat.session = Some(ui::SessionRow {
        id: "ses_q".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: true,
        waiting: false,
    });
    state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::PendingInput {
            id: "msg_queued".into(),
            text: "queued prompt".into(),
            edit_revision: Some(0),
            delivery: ui::PendingDelivery::Queue,
        }],
    });
    let (actions, mut window) = mount(cx, state);
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    assert!(window.debug_bounds("message-copy-msg_sent").is_some());
    assert!(window.debug_bounds("message-undo-msg_sent").is_none());
    assert!(window.debug_bounds("message-edit-msg_sent").is_none());
    let queued = window.debug_bounds("user-bubble-msg_queued").unwrap();
    window.simulate_click(queued.center(), Default::default());
    assert!(window.debug_bounds("message-overlay").is_none());
    assert!(actions.borrow().is_empty());
    let edit = window.debug_bounds("message-edit-msg_queued").unwrap();
    let undo = window.debug_bounds("message-undo-msg_queued").unwrap();
    assert!(undo.top() >= queued.bottom() && edit.top() >= queued.bottom());
    window.simulate_click(edit.center(), Default::default());
    assert!(
        actions.borrow().is_empty(),
        "opening Edit must not withdraw the message"
    );
    window.simulate_click(undo.center(), Default::default());
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::ChangePendingInput {
            revision: 4,
            session_id,
            message_id,
            action: ui::PendingInputAction::Remove,
        }] if session_id == "ses_q" && message_id == "msg_queued"
    ));
}

#[gpui::test]
fn clicking_a_link_opens_it_without_opening_the_overlay(cx: &mut TestAppContext) {
    let platform = cx.clone();
    let (_, mut window) = mount(
        cx,
        interactive_state(vec![message(
            "msg_a",
            false,
            "[docs](https://example.test/docs)",
        )]),
    );
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let text = window.debug_bounds("transcript-4-msg_a-0-0").unwrap();
    window.simulate_click(
        gpui::point(text.origin.x + gpui::px(6.), text.center().y),
        Default::default(),
    );
    assert_eq!(
        platform.opened_url().as_deref(),
        Some("https://example.test/docs")
    );
    assert!(window.debug_bounds("message-overlay").is_none());
}

#[gpui::test]
fn relative_file_links_without_a_session_directory_report_why_they_cannot_open(
    cx: &mut TestAppContext,
) {
    let platform = cx.clone();
    let (_, mut window) = mount(
        cx,
        interactive_state(vec![message("msg_a", false, "[lib](./src/lib.rs:3)")]),
    );
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let text = window.debug_bounds("transcript-4-msg_a-0-0").unwrap();
    window.simulate_click(
        gpui::point(text.origin.x + gpui::px(4.), text.center().y),
        Default::default(),
    );
    assert_eq!(platform.opened_url(), None);
    assert!(window.debug_bounds("transcript-feedback").is_some());
}

fn focus_tool(id: &str, name: &str, status: &str) -> ui::MessagePart {
    ui::MessagePart::Tool {
        id: id.into(),
        name: name.into(),
        status: status.into(),
        input: r#"{"command":"bun test"}"#.into(),
        content: Vec::new(),
        executed: None,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    }
}

#[derive(Default)]
struct FocusSheet {
    presentation: Presentation,
    state: ui::State,
    session: Vec<ui::Message>,
    saved: Rc<RefCell<Vec<Saved>>>,
    interaction: gpui_view::TranscriptUi,
}

impl Render for FocusSheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let units = ycoding_desktop::atelier::units(&self.session, true);
        let saved = self.saved.clone();
        gpui::div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_view::focus_sheet(
                &self.state,
                &units,
                None,
                Some(gpui::div().child("Decision dock").into_any_element()),
                self.presentation,
                ycoding_desktop::presentation::shell_palette("dark", true),
                false,
                Rc::new(|_: Intent| {}),
                Rc::new(move |revision, session, message, digest| {
                    saved
                        .borrow_mut()
                        .push((revision, session, message, digest));
                }),
                &self.interaction,
            ))
    }
}

#[gpui::test]
fn focus_progressive_native_composition_keeps_the_first_component_and_rejects_actions(
    cx: &mut TestAppContext,
) {
    let start = "Estimator\n\n```ycoding-ui\n{\"v\":1,\"id\":\"cost\",\"kind\":\"artifact\",\"title\":\"Estimate\",\"text\":\"Unit price times count\",\"operation\":\"multiply\",\"columns\":[\"Item\",\"Price\"],\"rows\":[[\"Unit\",\"12\"]]}\n";
    let mut reply = message("msg_amount", false, start);
    reply.streaming = true;
    let session = vec![message("msg_quote", true, "Estimate the batch cost"), reply];
    let (sheet, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        ..Default::default()
    });
    cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(800.)));
    let first = cx
        .debug_bounds("model-ui-cost")
        .expect("first complete record is native before the fence closes");
    assert!(cx.debug_bounds("model-ui-issue").is_some());
    let plus = cx.debug_bounds("increase-cost").unwrap();
    cx.simulate_click(plus.center(), Default::default());
    assert!(cx.debug_bounds("result-cost-24").is_some());
    sheet.update(cx, |sheet, cx| {
        sheet.session[1].streaming = false;
        sheet.session[1].text.push_str("{\"v\":1,\"id\":\"run\",\"kind\":\"tool\",\"title\":\"Run\",\"text\":\"Preview\",\"action\":\"submit\"}\n```");
        sheet.state = interactive_state(sheet.session.clone());
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("model-ui-cost").unwrap().origin,
        first.origin
    );
    assert!(cx.debug_bounds("result-cost-24").is_some());
    assert!(cx.debug_bounds("model-ui-run").is_none());
    assert!(cx.debug_bounds("model-ui-issue").is_some());
    assert!(cx.debug_bounds("model-ui-source").is_some());
    let expand = cx.debug_bounds("expand-cost").unwrap();
    cx.simulate_click(expand.center(), Default::default());
    assert!(cx.debug_bounds("artifact-workspace").is_some());
    assert!(cx.debug_bounds("result-cost-24").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("artifact-workspace").is_none());
    assert_eq!(
        cx.debug_bounds("model-ui-cost").unwrap().origin,
        first.origin
    );
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("artifact-workspace").is_some());
}

#[gpui::test]
fn focus_keeps_sent_evidence_literal_and_copies_the_original_prompt_once(cx: &mut TestAppContext) {
    let reference = ycoding_client::atelier::Evidence {
        session_id: "ses_q".into(),
        message_id: "msg_a".into(),
        event_id: "tool:edit".into(),
        label: "File changes · completed".into(),
        excerpt: "https://example.test/not-a-link [Image 1] `@file` $tool".into(),
        source: "edit".into(),
    };
    let refs = &[reference];
    let text = ycoding_client::atelier::evidence_prompt(
        "ses_q",
        "https://example.test/question",
        refs,
        refs,
    )
    .unwrap();
    let mut prompt = message("sent", true, &text);
    prompt.parts.push(ui::MessagePart::Text(text.clone()));
    prompt.delivery = ui::DeliveryStatus::Read;
    let session = vec![prompt];
    let platform = cx.clone();
    let selection = gpui_view::TranscriptUi::default();
    let interaction = selection.clone();
    let (_, window) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        interaction,
        ..Default::default()
    });
    window.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    let question = window.debug_bounds("transcript-4-sent-0").unwrap();
    let label = window.debug_bounds("transcript-4-sent-0-label-0").unwrap();
    let excerpt = window
        .debug_bounds("transcript-4-sent-0-excerpt-0")
        .unwrap();
    assert!(question.bottom() < label.top() && label.bottom() <= excerpt.top());
    let start = gpui::point(excerpt.left() + gpui::px(6.), excerpt.top() + gpui::px(12.));
    window.simulate_click(start, Default::default());
    assert_eq!(platform.opened_url(), None);
    assert!(window.debug_bounds("message-overlay").is_none());
    let copy = window.debug_bounds("message-copy-sent").unwrap();
    window.simulate_click(copy.center(), Default::default());
    assert_eq!(
        platform.read_from_clipboard().and_then(|item| item.text()),
        Some(text.clone())
    );
    assert!(window.debug_bounds("message-overlay").is_none());
    window.simulate_click(
        gpui::point(question.left() + gpui::px(6.), question.center().y),
        Default::default(),
    );
    assert_eq!(
        platform.opened_url().as_deref(),
        Some("https://example.test/question")
    );
    assert!(window.debug_bounds("message-overlay").is_none());
    window.simulate_keystrokes("cmd-a");
    assert_eq!(selection.selected_markdown(), Some(text));
}

#[gpui::test]
fn focus_optimistic_new_chat_precedes_session_selection(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.chat.outbox.push(ui::OutboxMessage {
        session_id: "ses_new".into(),
        id: "msg_new".into(),
        text: "Review paging".into(),
        status: ui::DeliveryStatus::Sending,
    });
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        ..Default::default()
    });
    assert!(cx.debug_bounds("focus-prompt-msg_new").is_some());
    assert!(cx.debug_bounds("delivery-sending-msg_new").is_some());
}

#[gpui::test]
fn focus_prompts_use_body_lines_and_show_delivery_and_step_metadata(cx: &mut TestAppContext) {
    let session = vec![
        message("short", true, "Review paging"),
        message("reply", false, "Done"),
        message("multi", true, "First line\nSecond line"),
    ];
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        ..Default::default()
    });
    for (id, height) in [("transcript-4-short-0", 22.), ("transcript-4-multi-0", 44.)] {
        assert_eq!(cx.debug_bounds(id).unwrap().size.height, gpui::px(height));
    }
    assert!(cx.debug_bounds("focus-stats-short").is_some());
    assert!(cx.debug_bounds("delivery-sent-short").is_some());
}

#[gpui::test]
fn focus_text_preferences_preserve_distinct_prompt_and_reply_lines(cx: &mut TestAppContext) {
    use ycoding_desktop::presentation::TextSize;
    let session = vec![
        message("ask", true, "Review paging"),
        message("answer", false, "Done"),
    ];
    let (view, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        ..Default::default()
    });
    for (size, prompt, reply) in [
        (TextSize::Small, 20.3, 20.3),
        (TextSize::Large, 26.1, 26.1),
        (TextSize::Default, 22., 23.2),
    ] {
        view.update(cx, |sheet, cx| {
            sheet.presentation.text_size = size;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("transcript-4-ask-0").unwrap().size.height,
            cx.update(|window, _| window.pixel_snap(gpui::px(prompt)))
        );
        assert_eq!(
            cx.debug_bounds("transcript-4-answer-0-0")
                .unwrap()
                .size
                .height,
            cx.update(|window, _| window.pixel_snap(gpui::px(reply)))
        );
    }
}

#[gpui::test]
fn focus_groups_sent_images_in_attachment_order(cx: &mut TestAppContext) {
    let text = "[Image 2] [Image 7] Compare with [Image 1]";
    let mut prompt = message("photos", true, text);
    prompt.parts.push(ui::MessagePart::Text(text.into()));
    let images = [
        (
            2,
            include_bytes!("../../../assets/brand/ycoding-icon-192.png").as_slice(),
        ),
        (
            7,
            include_bytes!("../../../assets/brand/ycoding-mark-256.png").as_slice(),
        ),
    ];
    for (n, bytes) in images {
        prompt.parts.push(ui::MessagePart::Attachment {
            name: format!("Image {n}.png"),
            mime: "image/png".into(),
            bytes: bytes.len() as u64,
            digest: n.to_string().repeat(64),
        });
    }
    let session = vec![prompt];
    let mut state = interactive_state(session.clone());
    state.chat.selected_session = Some("ses_photos".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_photos".into(),
        title: "Photos".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.image_previews = images
        .map(|(n, bytes)| ui::ImagePreview {
            revision: 4,
            session_id: "ses_photos".into(),
            message_id: "photos".into(),
            digest: n.to_string().repeat(64),
            status: ui::ImageStatus::Ready {
                mime: "image/png".into(),
                bytes: bytes.into(),
            },
        })
        .into();
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let interaction = gpui_view::TranscriptUi::default();
    let ui = interaction.clone();
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        interaction: ui,
        saved: output,
        presentation: Presentation::default(),
    });
    cx.run_until_parked();
    for (_, bytes) in images {
        let source = std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            bytes.to_vec(),
        ));
        assert!(cx.update(|window, cx| source.get_render_image(window, cx).is_some()));
    }
    interaction.select_all();
    assert_eq!(interaction.selected_markdown().as_deref(), Some(text));
    let first = cx
        .debug_bounds("focus-image-photos-0")
        .expect("first thumbnail");
    let second = cx
        .debug_bounds("focus-image-photos-1")
        .expect("second thumbnail");
    assert_eq!(first.size, gpui::size(gpui::px(160.), gpui::px(120.)));
    assert_eq!(first.top(), second.top());
    assert!(first.right() < second.left());
    let save = cx
        .debug_bounds(format!("save-photos-{}", "7".repeat(64)).leak())
        .unwrap();
    cx.simulate_click(save.center(), Default::default());
    assert_eq!(
        *saved.borrow(),
        vec![(4, "ses_photos".into(), "photos".into(), "7".repeat(64))]
    );
}

const D34_BUBBLE_MAX: f32 = 672.;
const D34_PADDING_X: f32 = 18.;
const D34_BORDER: f32 = 1.;
const D34_LINE: f32 = 22.;

#[gpui::test]
fn desktop_atelier_focus_prose_and_lists_span_the_code_width(cx: &mut TestAppContext) {
    let prompt = "Review the changes in the paging controls and check how the table responds to a narrow window. ".repeat(6);
    let text = prompt.clone();
    let session = vec![
        message("question", true, &prompt),
        message(
            "answer",
            false,
            &format!(
                "{}\n\n- Check the first page.\n\n```sh\nbun test\n```",
                "The first page keeps its offset while additional records load. ".repeat(6),
            ),
        ),
    ];
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        ..Default::default()
    });
    for width in [1760., 1000.] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(1000.)));
        let prompt = cx.debug_bounds("transcript-4-question-0").unwrap();
        let reply = cx.debug_bounds("focus-reply-answer").unwrap();
        let paragraph = cx.debug_bounds("transcript-4-answer-0-0").unwrap();
        let list = cx.debug_bounds("transcript-4-answer-0-1").unwrap();
        let code = cx.debug_bounds("transcript-4-answer-0-2-code").unwrap();
        assert_eq!(paragraph.left(), reply.left());
        assert!(
            paragraph.right() >= code.right(),
            "prose fills the code track"
        );
        assert!(list.right() >= code.right(), "lists fill the code track");
        if width > 1000. {
            let wrap = D34_BUBBLE_MAX - 2. * (D34_PADDING_X + D34_BORDER);
            let text = gpui::SharedString::from(text.trim().to_owned());
            let wrapped = cx.update(|window, _| {
                let run = window.text_style().to_run(text.len());
                window
                    .text_system()
                    .shape_text(
                        text.clone(),
                        gpui::px(14.),
                        &[run],
                        Some(gpui::px(wrap)),
                        None,
                    )
                    .expect("shape the full prompt")
            });
            let lines: usize = wrapped
                .iter()
                .map(|line| line.wrap_boundaries.len() + 1)
                .sum();
            assert!(lines > 1, "the fixture must wrap to prove the geometry");
            assert_eq!(
                wrapped.iter().map(|line| line.text.len()).sum::<usize>(),
                text.len(),
                "the measured text is the whole prompt"
            );
            assert!(
                (f32::from(prompt.size.width) - wrap).abs() < 0.01,
                "prompt text spans the D34 track: {prompt:?} vs {wrap}"
            );
            assert!(
                (f32::from(prompt.size.height) - lines as f32 * D34_LINE).abs() < 0.01,
                "prompt height is every wrapped 14/22 line: {prompt:?} vs {lines} lines"
            );
        } else {
            assert!(
                prompt.size.height <= gpui::px(240.),
                "long prompt is not a display headline: {prompt:?}"
            );
        }
        assert!(reply.left() < prompt.left() && reply.right() > prompt.right());
        assert!(reply.size.width > gpui::px(width - 100.));
    }
}

#[gpui::test]
fn focus_contains_every_prompt_in_a_long_session(cx: &mut TestAppContext) {
    let session: Vec<_> = (0..36)
        .map(|index| message(&format!("question-{index}"), true, "Review paging"))
        .collect();
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: interactive_state(session.clone()),
        session,
        ..Default::default()
    });
    let first = cx.debug_bounds("focus-prompt-question-0").unwrap();
    let last = cx.debug_bounds("focus-prompt-question-35").unwrap();
    assert!(first.bottom() < last.top());
    assert!(cx.debug_bounds("focus-folio-map").is_none());
}

#[gpui::test]
fn focus_shows_all_prompts_and_gates_without_a_pager(cx: &mut TestAppContext) {
    let mut first = message("msg_first", true, "Audit paging");
    first.parts = vec![ui::MessagePart::Text("Audit paging".into())];
    let mut answer = message("msg_answer", false, "Two boundaries");
    answer.parts = vec![ui::MessagePart::Text("Two boundaries".into())];
    let mut prompt = message("msg_prompt", true, "Fix paging");
    prompt.parts = vec![ui::MessagePart::Text("Fix paging".into())];
    let mut reply = message("msg_reply", false, "Fixed");
    reply.parts = vec![
        focus_tool("part_shell", "shell", "completed"),
        focus_tool("part_child", "subagent", "running"),
        focus_tool("part_read", "read", "error"),
        ui::MessagePart::Text("Fixed".into()),
    ];
    let mut state = interactive_state(vec![first, answer, prompt, reply]);
    state.chat.selected_session = Some("ses_focus".into());
    let gate = ui::PendingRequest {
        id: "req_build".into(),
        owner_session_id: "ses_focus".into(),
        title: "Run bun run build".into(),
        details: ui::DisplayValue::Text("bun run build".into()),
        kind: ui::RequestKind::Permission { allow_always: true },
        created: Some(9),
    };
    state.chat.requests = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![gate],
    });
    let session = match &state.chat.transcript {
        ui::Read::Ready(read) => read.value.clone(),
        _ => unreachable!(),
    };
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        ..Default::default()
    });
    let headline = cx.debug_bounds("focus-prompt-msg_prompt").unwrap();
    assert!(cx.debug_bounds("focus-prompt-msg_first").unwrap().bottom() < headline.top());
    assert!(cx.debug_bounds("focus-kicker").is_none());
    let reply = cx.debug_bounds("focus-reply-msg_reply").unwrap();
    assert!(
        reply.left() < headline.left(),
        "the open reply begins before the inset prompt"
    );
    for kind in ["prompt", "tool", "subagent", "error", "reply", "gate"] {
        assert!(
            cx.debug_bounds(format!("focus-node-0-{kind}").leak())
                .is_none(),
            "no spine node is drawn ({kind})"
        );
    }
    assert!(cx.debug_bounds("focus-gate-card-req_build").is_some());
    assert!(cx.debug_bounds("focus-folio-map").is_none());
}

#[gpui::test]
fn desktop_atelier_focus_shows_resident_steps_and_notices_without_details(cx: &mut TestAppContext) {
    let mut failed_glob = ui::Message {
        id: "msg_glob".into(),
        created: 2_000,
        streaming: false,
        author: "GSD".into(),
        text: String::new(),
        from_user: false,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![ui::MessagePart::Tool {
            id: "call_glob".into(),
            name: "glob".into(),
            status: "failed".into(),
            input: r#"{"pattern":"*"}"#.into(),
            content: vec![],
            executed: Some(true),
            time: ui::ToolTime {
                created: Some(2_000),
                ran: Some(2_000),
                completed: Some(2_002),
            },
            structured: None,
            result: None,
            error: Some(ui::ToolError {
                kind: None,
                message: "Search path escapes the active Location".into(),
            }),
        }],
        rating: None,
    };
    let shell_step = ui::Message {
        id: "msg_shell".into(),
        created: 2_100,
        streaming: false,
        author: "GSD".into(),
        text: String::new(),
        from_user: false,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![
            ui::MessagePart::Reasoning("Inspecting files".into()),
            focus_tool("call_read", "read", "completed"),
            ui::MessagePart::Text("Checking the test output".into()),
            focus_tool("call_shell", "shell", "completed"),
            ui::MessagePart::Text("The checks passed".into()),
        ],
        rating: None,
    };
    failed_glob.streaming = false;
    let compaction = ui::Message {
        id: "msg_cmp".into(),
        created: 1_900,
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
            metrics: Some(ui::CompactionMetrics {
                excluded_messages: 176,
                input_tokens: 806_000,
                retained_tokens: 85_000,
            }),
        })],
        rating: None,
    };
    let session = vec![compaction, failed_glob, shell_step];
    let mut state = interactive_state(session.clone());
    state.chat.selected_session = Some("ses_focus".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_focus".into(),
        title: "Compacted".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 2_200,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.transcript_history = Some(ui::TranscriptHistory {
        session_id: "ses_focus".into(),
        revision: 4,
        generation: 0,
        list: 0,
        notices: ui::Read::Ready(vec![
            ui::TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({
                "id": "recall_old",
                "created": 100,
                "data": {
                    "key": "k_old",
                    "outcome": "injected",
                    "trigger": "prompt",
                    "methods": ["exact"],
                    "items": [{"id": "old/note", "kind": "memory", "stage": "injected", "method": "exact", "source": {"id": "old/note", "revision": "r1"}}],
                    "elapsedMs": 10,
                    "injectedTokens": 200
                }
            }))),
            ui::TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({
                "id": "recall_new",
                "created": 2_050,
                "data": {
                    "key": "k_new",
                    "outcome": "injected",
                    "trigger": "prompt",
                    "methods": ["exact"],
                    "items": [{"id": "new/note", "kind": "memory", "stage": "injected", "method": "exact", "source": {"id": "new/note", "revision": "r1"}}],
                    "elapsedMs": 12,
                    "injectedTokens": 120
                }
            }))),
        ]),
        position: None,
    });
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        ..Default::default()
    });
    assert!(
        cx.debug_bounds("focus-compaction-msg_cmp").is_some(),
        "compaction divider is visible"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_glob-call_glob-chip")
            .is_some(),
        "failed exploration tools remain visible"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_glob-call_glob-error")
            .is_some(),
        "failed tool error summary is visible inline"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_shell-call_shell-chip")
            .is_some(),
        "settled outcome tools remain visible"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_shell-call_read-chip")
            .is_some(),
        "successful exploration tools are visible without an action"
    );
    assert!(
        cx.debug_bounds("reasoning-ses_focus-msg_shell-0-summary")
            .is_some(),
        "reasoning is visible inline"
    );
    assert!(
        cx.debug_bounds("transcript-4-msg_shell-2-0").is_some(),
        "interim replies are visible inline"
    );
    assert!(cx.debug_bounds("transcript-4-msg_shell-4-0").is_some());
    assert!(
        cx.debug_bounds("atelier-details-msg_glob").is_none(),
        "there is no per-unit Details control"
    );
    let notice = cx.debug_bounds("recall-summary").unwrap();
    let before = cx
        .debug_bounds("focus-tool-msg_glob-call_glob-error")
        .unwrap();
    let after = cx
        .debug_bounds("focus-tool-msg_shell-call_read-chip")
        .unwrap();
    assert!(before.bottom() <= notice.top() && notice.bottom() <= after.top());
}

#[test]
fn desktop_atelier_board_uses_the_reported_shell_command() {
    use ycoding_desktop::atelier::{self, Lane, Sheet};

    let mut command = focus_tool("call_shell", "shell", "completed");
    let ui::MessagePart::Tool { input, .. } = &mut command else {
        unreachable!()
    };
    *input = r#"{"description":"Run tests","commandPreview":"bun test"}"#.into();
    let mut diff = focus_tool("call_bash", "bash", "completed");
    let ui::MessagePart::Tool { input, .. } = &mut diff else {
        unreachable!()
    };
    *input = r#"{"description":"Compare changes","commandPreview":"git diff"}"#.into();
    let mut status = focus_tool("call_status", "shell", "completed");
    let ui::MessagePart::Tool { input, .. } = &mut status else {
        unreachable!()
    };
    *input = r#"{"description":"Check working tree","commandPreview":"git status"}"#.into();
    let mut reply = message("reply", false, "Checks passed");
    reply.parts = vec![command, diff, status];
    let units = atelier::units(&[message("prompt", true, "Run checks"), reply], false);
    let board = atelier::canvas(&atelier::Input {
        session: Some("session"),
        units: &units,
        children: &[],
        origins: None,
        gates: vec![],
        older_history: false,
        picked: None,
        live: None,
    });
    let (_, artifacts) = board
        .lanes
        .iter()
        .find(|(lane, _)| *lane == Lane::Artifacts)
        .unwrap();
    let Sheet::Shells { shells, hidden } = &artifacts[0].sheet else {
        panic!("expected shell artifact");
    };
    assert_eq!(*hidden, 1);
    assert_eq!(shells.len(), 2);
    assert_eq!(shells[0].command_preview.as_deref(), Some("git diff"));
    assert_eq!(shells[1].command_preview.as_deref(), Some("git status"));
}

fn reply(id: &str, text: &str, rating: Option<ui::Rating>) -> ui::Message {
    ui::Message {
        parts: vec![ui::MessagePart::Reply {
            text: text.into(),
            completed: Some(2),
            failed: false,
        }],
        rating,
        ..message(id, false, text)
    }
}

fn reaction_state(running: bool) -> ui::State {
    let mut state = interactive_state(vec![
        message("msg_prompt", true, "Name a colour"),
        reply("msg_earlier", "Teal", Some(ui::Rating::Down)),
        message("msg_retry", true, "Another"),
        reply("msg_latest", "Amber", Some(ui::Rating::Up)),
    ]);
    state.chat.session = Some(ui::SessionRow {
        id: "ses_example".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running,
        waiting: false,
    });
    state
}

fn react(message_id: &str, reaction: ui::Reaction) -> Intent {
    Intent::React {
        revision: 4,
        session_id: "ses_example".into(),
        message_id: message_id.into(),
        reaction,
    }
}

#[gpui::test]
fn settled_replies_offer_thumbs_and_the_latest_offers_regenerate(cx: &mut TestAppContext) {
    let (actions, mut cx) = mount(cx, reaction_state(false));
    cx.run_until_parked();
    assert!(cx.debug_bounds("reply-regenerate-msg_earlier").is_none());
    let copy = cx.debug_bounds("message-copy-msg_latest").unwrap();
    let up = cx.debug_bounds("reply-up-msg_latest").unwrap();
    assert!(copy.right() <= up.left());
    assert!((copy.center().y - up.center().y).abs() <= gpui::px(1.));
    for id in [
        "reply-up-msg_latest",
        "reply-down-msg_latest",
        "reply-regenerate-msg_latest",
        "reply-up-msg_earlier",
    ] {
        let bounds = cx.debug_bounds(id).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
    }
    assert_eq!(
        actions.borrow().as_slice(),
        &[
            react("msg_latest", ui::Reaction::Rate(None)),
            react("msg_latest", ui::Reaction::Rate(Some(ui::Rating::Down))),
            react("msg_latest", ui::Reaction::Regenerate),
            react("msg_earlier", ui::Reaction::Rate(Some(ui::Rating::Up))),
        ]
    );
}

#[gpui::test]
fn a_running_session_keeps_thumbs_but_cannot_regenerate(cx: &mut TestAppContext) {
    let (actions, mut cx) = mount(cx, reaction_state(true));
    cx.run_until_parked();
    let regenerate = cx.debug_bounds("reply-regenerate-msg_latest").unwrap();
    cx.simulate_click(regenerate.center(), Default::default());
    assert!(actions.borrow().is_empty());
    let up = cx.debug_bounds("reply-up-msg_latest").unwrap();
    cx.simulate_click(up.center(), Default::default());
    assert_eq!(
        actions.borrow().as_slice(),
        &[react("msg_latest", ui::Reaction::Rate(None))]
    );
}

#[gpui::test]
fn focus_replies_carry_copy_and_reactions_and_a_click_opens_no_overlay(cx: &mut TestAppContext) {
    let state = reaction_state(false);
    let session = match &state.chat.transcript {
        ui::Read::Ready(messages) => messages.value.clone(),
        _ => unreachable!(),
    };
    let (_, window) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        ..Default::default()
    });
    window.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(900.)));
    let reply = window.debug_bounds("focus-reply-msg_latest").unwrap();
    window.simulate_click(
        gpui::point(reply.left() + gpui::px(6.), reply.top() + gpui::px(30.)),
        Default::default(),
    );
    assert!(window.debug_bounds("message-overlay").is_none());
    let copy = window.debug_bounds("message-copy-msg_latest").unwrap();
    let up = window.debug_bounds("reply-up-msg_latest").unwrap();
    assert!(copy.top() >= reply.top() && copy.right() <= up.left());
    assert!(window.debug_bounds("reply-regenerate-msg_latest").is_some());
    assert!(
        window
            .debug_bounds("reply-regenerate-msg_earlier")
            .is_none()
    );
    assert!(window.debug_bounds("message-copy-msg_prompt").is_some());
    window.simulate_click(copy.center(), Default::default());
    assert_eq!(
        window
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Amber")
    );
}

fn tool_step(id: &str) -> ui::Message {
    ui::Message {
        parts: vec![
            ui::MessagePart::Reasoning(ui::ReasoningPart {
                text: "Checking the tree".into(),
                created: Some(1),
                completed: Some(2),
            }),
            ui::MessagePart::Reply {
                text: "\n  ".into(),
                completed: Some(2),
                failed: false,
            },
            focus_tool(&format!("call_{id}"), "bash", "completed"),
        ],
        ..message(id, false, "")
    }
}

fn turn_state(messages: Vec<ui::Message>) -> ui::State {
    let mut state = reaction_state(false);
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: messages,
    });
    state
}

const STEPS: [&str; 3] = ["msg_step_1", "msg_step_2", "msg_step_3"];

fn tool_only_turn(reply_text: Option<&str>) -> Vec<ui::Message> {
    let mut messages = vec![message("msg_prompt", true, "Run the checks")];
    messages.extend(STEPS.map(tool_step));
    messages.extend(reply_text.map(|text| reply("msg_reply", text, None)));
    messages
}

#[gpui::test]
fn three_tool_only_steps_and_a_reply_show_one_action_row_on_the_reply(cx: &mut TestAppContext) {
    let (_, mut cx) = mount(cx, turn_state(tool_only_turn(Some("All checks pass"))));
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(1400.)));
    for id in STEPS {
        for control in ["message-copy", "reply-up", "reply-down", "reply-regenerate"] {
            assert!(
                cx.debug_bounds(format!("{control}-{id}").leak()).is_none(),
                "{control} on {id}"
            );
        }
    }
    for control in ["message-copy", "reply-up", "reply-down", "reply-regenerate"] {
        assert!(
            cx.debug_bounds(format!("{control}-msg_reply").leak())
                .is_some(),
            "{control}"
        );
    }
}

#[gpui::test]
fn a_tool_only_turn_without_text_shows_no_action_row(cx: &mut TestAppContext) {
    let (_, mut cx) = mount(cx, turn_state(tool_only_turn(None)));
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(1400.)));
    for id in STEPS {
        for control in ["message-copy", "reply-up", "reply-down", "reply-regenerate"] {
            assert!(
                cx.debug_bounds(format!("{control}-{id}").leak()).is_none(),
                "{control} on {id}"
            );
        }
    }
}

#[gpui::test]
fn focus_shows_the_action_row_only_on_the_turn_output(cx: &mut TestAppContext) {
    let state = turn_state(tool_only_turn(Some("All checks pass")));
    let session = tool_only_turn(Some("All checks pass"));
    let (_, window) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        ..Default::default()
    });
    window.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1400.)));
    for id in STEPS {
        assert!(
            window
                .debug_bounds(format!("reply-up-{id}").leak())
                .is_none()
        );
        assert!(
            window
                .debug_bounds(format!("message-copy-{id}").leak())
                .is_none()
        );
    }
    assert!(window.debug_bounds("reply-up-msg_reply").is_some());
    assert!(window.debug_bounds("message-copy-msg_reply").is_some());
}

#[gpui::test]
fn a_thought_row_names_its_disclosure_like_web(cx: &mut TestAppContext) {
    let mut thought = reply("msg_thought", "Answer", None);
    thought.parts.insert(
        0,
        ui::MessagePart::Reasoning(ui::ReasoningPart {
            text: "Weighing the options".into(),
            created: Some(1),
            completed: Some(4),
        }),
    );
    let (_, mut cx) = mount(cx, interactive_state(vec![thought]));
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let summary = cx
        .debug_bounds("reasoning-session-msg_thought-0-summary")
        .unwrap();
    let hint = cx
        .debug_bounds("reasoning-session-msg_thought-0-hint-closed")
        .unwrap();
    assert!(summary.left() < hint.left() && hint.right() <= summary.right());
    cx.simulate_click(summary.center(), Default::default());
    assert!(
        cx.debug_bounds("reasoning-session-msg_thought-0-hint-open")
            .is_some()
    );
}

#[gpui::test]
fn a_meeting_tool_result_renders_in_chat_as_a_live_card_without_a_tool_chip(
    cx: &mut TestAppContext,
) {
    let result = serde_json::json!({
        "meeting": { "id": "m1", "status": "recording", "title": "Design sync" },
        "meet": "https://meet.google.com/abc-defg-hij",
        "viewUrl": "http://127.0.0.1:1/meeting",
        "segments": [
            { "id": "s1", "text": "Ship the shared voice schema first.", "source": "remote" },
            { "id": "s2", "text": "Agreed, the tap streams into this Session.", "source": "microphone" }
        ],
        "audio": { "native": true, "sources": { "remote": "capturing", "microphone": "enabled" } },
        "config": { "transcription": { "provider": "google", "model": "gemini-4-live-translate" } }
    })
    .to_string();
    let message = |id: &str, name: &str, structured: &str| ui::Message {
        id: id.into(),
        created: 2_000,
        streaming: false,
        author: "GSD".into(),
        text: String::new(),
        from_user: false,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![ui::MessagePart::Tool {
            id: format!("call_{name}"),
            name: name.into(),
            status: "completed".into(),
            input: r#"{"action":"start","meet":"abc-defg-hij"}"#.into(),
            content: vec![],
            executed: Some(true),
            time: ui::ToolTime::default(),
            structured: Some(structured.into()),
            result: None,
            error: None,
        }],
        rating: None,
    };
    let session = vec![
        message("msg_meeting", "meeting", &result),
        message("msg_other", "shell", &result),
    ];
    let mut state = interactive_state(session.clone());
    state.chat.selected_session = Some("ses_focus".into());
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        ..Default::default()
    });
    assert!(
        cx.debug_bounds("focus-meeting-msg_meeting-call_meeting")
            .is_some(),
        "the real meeting tool result is shown as a card in chat"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_meeting-call_meeting-chip")
            .is_none(),
        "the meeting result replaces the generic tool chip"
    );
    assert!(
        cx.debug_bounds("focus-tool-msg_other-call_shell-chip")
            .is_some()
            && cx
                .debug_bounds("focus-meeting-msg_other-call_shell")
                .is_none(),
        "only the meeting tool gets the card"
    );
}

#[gpui::test]
fn a_file_link_node_sits_on_its_text_and_opens_once_by_enter_and_by_a_press(
    cx: &mut TestAppContext,
) {
    let mut state = interactive_state(vec![message(
        "msg_a",
        false,
        "The note is at [release-note.md](./release-note.md).",
    )]);
    state.chat.selected_session = Some("ses_a".into());
    let (actions, mut window) = mount(cx, state);
    window.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    let opened = || {
        actions
            .borrow()
            .iter()
            .filter(|intent| {
                matches!(
                    intent,
                    ui::Intent::Artifact(ycoding_desktop::artifact::Command::Open {
                        revision: 4,
                        session_id,
                        path,
                    }) if session_id == "ses_a" && path == "./release-note.md"
                )
            })
            .count()
    };
    for _ in 0..4 {
        window.update(|window, cx| window.focus_next(cx));
        window.simulate_keystrokes("enter");
        if opened() > 0 {
            break;
        }
    }
    assert_eq!(opened(), 1, "Enter on the focused link");
    let link = window.debug_bounds("transcript-link").unwrap();
    window.simulate_click(link.center(), Default::default());
    assert_eq!(opened(), 2, "a press at the centre of the link node");
}
