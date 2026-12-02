#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    use gpui::{AppContext as _, Context, QuitMode, Window, WindowOptions, div, prelude::*};
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool},
    };
    use std::{cell::RefCell, rc::Rc, time::Duration};
    use ycoding_desktop::gpui_input::{Input, check_protected_input};

    struct Composer {
        input: Input,
        frames: usize,
    }

    impl Render for Composer {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.frames += 1;
            div().size_full().child(self.input.view())
        }
    }

    fn appkit_text_has_focus() -> bool {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let window: *mut AnyObject = msg_send![app, keyWindow];
            if window.is_null() {
                return false;
            }
            let responder: *mut AnyObject = msg_send![window, firstResponder];
            if responder.is_null() {
                return false;
            }
            let owns_focus: Bool = msg_send![responder, isKindOfClass: class!(NSTextView)];
            owns_focus.as_bool()
        }
    }

    const DRAFT: &str = "before [Image 1] after";
    let outcome = Rc::new(RefCell::new(Err("AppKit smoke test exited early".into())));
    let result = outcome.clone();
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let window = match cx.open_window(WindowOptions::default(), |window, cx| {
            check_protected_input(window, cx)
                .expect("masked input clears immediately after extraction");
            let input = Input::new(window, cx, "Smoke test draft", Rc::new(|_| false))
                .expect("attach NSTextView to a real GPUI window on the main thread");
            cx.new(|_| Composer { input, frames: 0 })
        }) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open GPUI window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.activate(true);
        cx.spawn(async move |cx| {
            let mut first_frame = None;
            for _ in 0..60 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let step = window.update(cx, |view, window, cx| {
                    if !window.is_window_active() || view.frames == 0 {
                        return None;
                    }
                    let focus = view.input.focus_handle(cx);
                    match first_frame {
                        None => {
                            if !view.input.set_text(DRAFT) || !view.input.set_selection(7, 9) {
                                return Some(Err(
                                    "could not set the native draft and selection".into()
                                ));
                            }
                            focus.focus(window, cx);
                            first_frame = Some(view.frames);
                            cx.notify();
                            None
                        }
                        Some(frame)
                            if view.frames > frame
                                && focus.is_focused(window)
                                && appkit_text_has_focus() =>
                        {
                            Some(if view.input.text() == DRAFT {
                                Ok(())
                            } else {
                                Err("redrawing the focused native composer changed its draft"
                                    .into())
                            })
                        }
                        Some(_) => None,
                    }
                });
                match step {
                    Ok(Some(outcome)) => {
                        *result.borrow_mut() = outcome;
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        *result.borrow_mut() = Err(format!("update GPUI window: {error}"));
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            *result.borrow_mut() =
                Err("no active, focused AppKit window redrew within six seconds".into());
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    let outcome = outcome.replace(Ok(()));
    if outcome.is_ok() {
        println!(
            "AppKit window activated, focused the composer, and retained the draft across redraw."
        );
    }
    outcome
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    Err("AppKit smoke requires macOS")
}
