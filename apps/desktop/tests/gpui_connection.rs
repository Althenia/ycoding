#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Banner {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Banner {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::connection_banner(
            &self.state,
            ycoding_desktop::presentation::shell_palette("dark", true),
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
        )
    }
}

#[gpui::test]
fn failed_connection_offers_keyboard_retry_and_settings(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Failed("Disconnected".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Banner {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::RetryConnection, Intent::Show(ui::Page::Settings)]
    ));
}

#[gpui::test]
fn a_refused_explicit_endpoint_banner_names_it_once_with_placed_actions(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.mode = Some(ui::Mode::Shared);
    state.connection.phase = ui::ConnectionPhase::Failed(
        "Could not reach the backend: health connection refused. Check that it is running.".into(),
    );
    state.settings.shared_endpoint = Some("http://127.0.0.1:42189/".into());
    let (_, cx) = cx.add_window_view(move |_, _| Banner {
        state,
        actions: Rc::default(),
    });
    cx.run_until_parked();
    let banner = cx.debug_bounds("connection-banner").expect("banner");
    let error = cx.debug_bounds("connection-error").expect("message");
    let endpoint = cx
        .debug_bounds("connection-endpoint")
        .expect("endpoint line");
    let actions = cx.debug_bounds("connection-actions").expect("actions");
    let retry = cx.debug_bounds("connection-Retry").expect("retry");
    let settings = cx
        .debug_bounds("connection-Open Settings")
        .expect("settings");
    for (name, inner) in [
        ("message", error),
        ("endpoint", endpoint),
        ("retry", retry),
        ("settings", settings),
    ] {
        assert!(
            inner.left() >= banner.left()
                && inner.top() >= banner.top()
                && inner.right() <= banner.right()
                && inner.bottom() <= banner.bottom(),
            "{name} {inner:?} escapes the banner {banner:?}"
        );
    }
    assert!(
        error.bottom() <= endpoint.top(),
        "endpoint sits under the message"
    );
    assert!(
        actions.left() >= error.right() && actions.left() >= endpoint.right(),
        "actions sit beside the copy: {actions:?} {error:?}"
    );
    for button in [retry, settings] {
        assert!(
            button.size.height >= gpui::px(28.),
            "{button:?} is a real target"
        );
        assert!(
            button.size.width >= gpui::px(56.),
            "{button:?} is a real target"
        );
    }
    assert!(retry.right() <= settings.left());
}
