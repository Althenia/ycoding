#![cfg(target_os = "macos")]
use gpui::{Context, FocusHandle, TestAppContext, Window, div, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view::{self, RailFilter},
    ui::{self, Intent},
};

struct Shell {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
    focus: FocusHandle,
    interaction: gpui_view::TranscriptUi,
}
impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| actions.borrow_mut().push(intent));
        let content = gpui_view::chat(
            &self.state,
            ycoding_desktop::presentation::Presentation {
                thinking: true,
                ..Default::default()
            },
            ycoding_desktop::presentation::shell_palette("dark", true),
            false,
            submit.clone(),
            Rc::new(|_, _, _, _| {}),
            Rc::new(|_| {}),
            div().into_any_element(),
            &self.interaction,
        )
        .into_any_element();
        gpui_view::workspace_shell(
            &self.state,
            &self.focus,
            submit.clone(),
            gpui_view::session_rail(
                &self.state,
                false,
                RailFilter::All,
                submit,
                Rc::new(|_| {}),
                ycoding_desktop::presentation::shell_palette("dark", true),
            )
            .into_any_element(),
            content,
            ycoding_desktop::presentation::shell_palette("dark", true),
        )
    }
}

#[gpui::test]
fn shell_routes_navigation_and_pending_actions_to_the_same_controller(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.sessions = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: ui::SessionPage::default(),
    });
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
    state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![ui::PendingInput {
            id: "msg_example".into(),
            text: "Pending".into(),
            delivery: ui::PendingDelivery::Queue,
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Shell {
            state,
            actions: output,
            focus,
            interaction: Default::default(),
        }
    });
    cx.simulate_keystrokes("tab enter");
    cx.simulate_keystrokes("tab shift-tab space");
    for selector in ["new-chat", "Remove-msg_example"] {
        let bounds = cx
            .debug_bounds(selector)
            .expect("visible controller action");
        cx.simulate_click(bounds.center(), Default::default());
    }
    assert!(
        matches!(&actions.borrow()[..], [Intent::Show(ui::Page::Chat), Intent::Show(ui::Page::Chat), Intent::NewChat, Intent::ChangePendingInput { revision: 7, session_id, message_id, action: ui::PendingInputAction::Remove }] if session_id == "ses_example" && message_id == "msg_example"),
        "unexpected controller actions: {:?}",
        actions.borrow(),
    );
}

#[gpui::test]
fn shell_retains_rail_and_pending_inputs_read_only_across_reconnect_gap(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.sessions = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: ui::SessionPage {
            items: vec![ui::SessionRow {
                id: "ses_example".into(),
                title: "Session".into(),
                directory: None,
                parent_id: None,
                origin: None,
                activity: 1,
                archived: false,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: false,
                waiting: false,
            }],
            next: None,
        },
    });
    state.chat.selected_session = Some("ses_example".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_example".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![ui::PendingInput {
            id: "msg_example".into(),
            text: "Pending".into(),
            delivery: ui::PendingDelivery::Queue,
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Shell {
            state,
            actions: output,
            focus,
            interaction: Default::default(),
        }
    });

    for phase in [
        ui::ConnectionPhase::Reconnecting,
        ui::ConnectionPhase::Ready {
            revision: 8,
            version: "test".into(),
            pid: 1,
        },
    ] {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.state.connection.phase = phase.clone();
                cx.notify();
            });
        });
        for selector in [
            "new-chat",
            "session-ses_example",
            "pin-ses_example",
            "Remove-msg_example",
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} should remain mounted during {phase:?}"));
            cx.simulate_click(bounds.center(), Default::default());
        }
        assert!(
            actions.borrow().is_empty(),
            "stale/reconnecting clicks must not dispatch intents during {phase:?}: {:?}",
            actions.borrow()
        );
    }

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            if let ui::Read::Ready(page) = &mut view.state.sessions {
                page.revision = 8;
            }
            cx.notify();
        });
    });
    let row = cx.debug_bounds("session-ses_example").unwrap();
    cx.simulate_click(row.center(), Default::default());
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::SelectSession { revision: 8, session_id }] if session_id == "ses_example"
    ));
}
