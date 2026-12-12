#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, div, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Shell {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
    interaction: gpui_view::TranscriptUi,
}
impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| actions.borrow_mut().push(intent));
        div().size_full().child(gpui_view::chat(
            &self.state,
            ycoding_desktop::presentation::Presentation {
                thinking: true,
                ..Default::default()
            },
            ycoding_desktop::presentation::shell_palette("dark", true),
            false,
            submit,
            Rc::new(|_, _, _, _| {}),
            Rc::new(|_| {}),
            div().into_any_element(),
            &self.interaction,
        ))
    }
}

#[gpui::test]
fn conversation_routes_pending_actions_to_the_controller(cx: &mut TestAppContext) {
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
        let _ = (window, cx);
        Shell {
            state,
            actions: output,
            interaction: Default::default(),
        }
    });
    let bounds = cx
        .debug_bounds("Remove-msg_example")
        .expect("visible controller action");
    cx.simulate_click(bounds.center(), Default::default());
    assert!(
        matches!(&actions.borrow()[..], [Intent::ChangePendingInput { revision: 7, session_id, message_id, action: ui::PendingInputAction::Remove }] if session_id == "ses_example" && message_id == "msg_example"),
        "unexpected controller actions: {:?}",
        actions.borrow(),
    );
}

#[gpui::test]
fn conversation_keeps_pending_inputs_read_only_across_the_reconnect_gap(cx: &mut TestAppContext) {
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
        let _ = (window, cx);
        Shell {
            state,
            actions: output,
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
        let selector = "Remove-msg_example";
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} should remain mounted during {phase:?}"));
        cx.simulate_click(bounds.center(), Default::default());
        assert!(
            actions.borrow().is_empty(),
            "stale/reconnecting clicks must not dispatch intents during {phase:?}: {:?}",
            actions.borrow()
        );
    }

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            if let ui::Read::Ready(pending) = &mut view.state.chat.pending_inputs {
                pending.revision = 8;
            }
            cx.notify();
        });
    });
    let remove = cx.debug_bounds("Remove-msg_example").unwrap();
    cx.simulate_click(remove.center(), Default::default());
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::ChangePendingInput { revision: 8, session_id, message_id, action: ui::PendingInputAction::Remove }]
            if session_id == "ses_example" && message_id == "msg_example"
    ));
}

#[cfg(feature = "visual-fixture")]
static JOURNEYS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(feature = "visual-fixture")]
#[test]
fn view_shortcuts_and_tab_arrows_switch_views_from_the_focused_composer() {
    let _serial = JOURNEYS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let executable = std::env::current_exe().expect("test executable");
    let fixture = executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    let result = std::process::Command::new(fixture)
        .args(["--view-keys", "1280x840"])
        .output()
        .expect("run the view key journey");
    assert!(
        result.status.success(),
        "view key journey failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(feature = "visual-fixture")]
#[test]
fn needs_you_pill_shows_the_pending_count_and_focuses_the_first_gate_on_click() {
    let _serial = JOURNEYS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let executable = std::env::current_exe().expect("test executable");
    let fixture = executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    let result = std::process::Command::new(fixture)
        .args(["--needs-you", "1280x840"])
        .output()
        .expect("run the needs you journey");
    assert!(
        result.status.success(),
        "needs you journey failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(feature = "visual-fixture")]
#[test]
fn a_sheet_under_the_floating_composer_is_clickable_above_it_and_blocked_by_it() {
    let _serial = JOURNEYS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let executable = std::env::current_exe().expect("test executable");
    let fixture = executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    let result = std::process::Command::new(fixture)
        .args(["--floating", "1280x775"])
        .output()
        .expect("run the floating composer journey");
    assert!(
        result.status.success(),
        "floating composer journey failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(feature = "visual-fixture")]
fn run_journey(flag: &str) {
    let _serial = JOURNEYS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let executable = std::env::current_exe().expect("test executable");
    let fixture = executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    let result = std::process::Command::new(fixture)
        .args([flag, "1280x840"])
        .output()
        .expect("run the journey");
    assert!(
        result.status.success(),
        "{flag} journey failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(feature = "visual-fixture")]
#[test]
fn composer_accepts_private_pasteboard_text_and_images_at_selection() {
    run_journey("--composer-paste");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn reading_room_panels_preserve_the_draft_and_inspector_selects_in_place() {
    run_journey("--reading-journey");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn a_timeline_event_opens_its_unit_in_the_focus_sheet_at_that_event() {
    run_journey("--timeline-click");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn landing_slash_tracks_native_keyboard_scroll_escape_and_click() {
    run_journey("--landing-slash");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn a_landing_starter_card_fills_the_draft() {
    run_journey("--landing-click");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn first_send_keeps_each_selected_surface_until_confirmation() {
    run_journey("--first-send");
}

#[cfg(feature = "visual-fixture")]
#[test]
fn model_apply_returns_to_the_composer_in_the_same_view() {
    run_journey("--model-apply");
}
