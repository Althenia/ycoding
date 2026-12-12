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
