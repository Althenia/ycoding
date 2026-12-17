#![cfg(target_os = "macos")]

use std::rc::Rc;

use gpui::{Context, TestAppContext, Window, div, prelude::*};
use ycoding_desktop::gpui_input::Input;

struct View;
impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[gpui::test]
fn native_input_refuses_a_non_main_thread(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| View);
    let error =
        cx.update(|window, cx| Input::new(window, cx, "Message draft", Rc::new(|_| false)).err());
    assert_eq!(
        error.as_deref(),
        Some("Text input must start on the main thread.")
    );
}

struct Buttons {
    presses: Rc<std::cell::RefCell<Vec<&'static str>>>,
}

impl Render for Buttons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = ycoding_desktop::presentation::shell_palette("dark", true);
        let button = |id: &'static str, action, enabled| {
            let presses = self.presses.clone();
            ycoding_desktop::gpui_view::composer_button(
                id,
                action,
                enabled,
                palette,
                Rc::new(move || presses.borrow_mut().push(id)),
            )
        };
        div()
            .flex()
            .gap_4()
            .child(button(
                "send",
                ycoding_desktop::gpui_view::ComposerButton::Send,
                true,
            ))
            .child(button(
                "stop",
                ycoding_desktop::gpui_view::ComposerButton::Stop,
                true,
            ))
            .child(button(
                "idle",
                ycoding_desktop::gpui_view::ComposerButton::Send,
                false,
            ))
    }
}

#[gpui::test]
fn composer_send_and_stop_are_labelled_icon_only_square_targets(cx: &mut TestAppContext) {
    use ycoding_desktop::gpui_view::ComposerButton;
    assert_eq!(ComposerButton::Send.label(), "Send prompt");
    assert_eq!(ComposerButton::Stop.label(), "Interrupt the running step");
    let presses = Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = presses.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Buttons { presses: output });
    for id in ["send", "stop", "idle"] {
        let bounds = cx.debug_bounds(id).unwrap();
        assert_eq!(bounds.size.width, bounds.size.height, "{id} is square");
        assert!(bounds.size.width >= gpui::px(32.), "{id} hit target");
        cx.simulate_click(bounds.center(), Default::default());
    }
    assert_eq!(presses.borrow().as_slice(), &["send", "stop"]);
}
