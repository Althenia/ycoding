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
            None,
        )
    }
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
        }],
    });
    let (_, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: Rc::default(),
        grouping: Grouping::Auto,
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
        }],
    });
    {
        let (_, cx) = cx.add_window_view(move |_, _| Transcript {
            state,
            saved: Rc::default(),
            grouping: Grouping::Auto,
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
        }],
    });
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: output,
        grouping: Grouping::Auto,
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
                    })
                    .collect(),
            }],
        });
        let (_, cx) = cx.add_window_view(move |_, _| Transcript {
            state,
            saved: Rc::default(),
            grouping,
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
                None,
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
                },
            ],
        });
        state.chat.outbox = vec![ui::OutboxMessage {
            id: "msg_sending".into(),
            session_id: "ses_1".into(),
            text: "Queued prompt".into(),
            status: ui::DeliveryStatus::Sending,
        }];
        let (_, cx) = cx.add_window_view(move |_, _| AnimatedTranscript { state, animate });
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
                }],
            },
        ],
    });
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: output,
        grouping: Grouping::Auto,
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
