#[cfg(target_os = "macos")]
#[path = "../src/gpui_host/offscreen.rs"]
mod offscreen;

#[cfg(target_os = "macos")]
#[path = "../tests/fixture_guard/require.rs"]
mod fixture_guard;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    fixture_guard::require()?;
    use gpui::{AppContext as _, Context, QuitMode, Window, div, prelude::*};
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

    const DRAFT: &str = "before [Image 1] after";
    let outcome = Rc::new(RefCell::new(Err("AppKit smoke test exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let fonts = cx.text_system();
        ycoding_desktop::fonts::register(fonts)
            .expect("distinct bundled families, weights and italics");
        let missing = gpui::font("DefinitelyMissingYCodingFont");
        let error = ycoding_desktop::fonts::verify_resolved(
            fonts,
            &missing,
            "DefinitelyMissingYCodingFont",
        )
        .expect_err("missing family must fail loudly instead of silently falling back");
        assert!(error.contains("fell back to"), "unexpected error: {error}");
        println!(
            "GPUI resolved Geist 400/450/500/600/700, Geist Pixel and JetBrains Mono, and rejected fallback."
        );
        let window = match cx.open_window(offscreen::options(), |window, cx| {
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
        cx.spawn(async move |cx| {
            let mut first_frame = None;
            for _ in 0..60 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let step = window.update(cx, |view, window, cx| {
                    if view.frames == 0 {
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
                                && view.input.is_native_first_responder() =>
                        {
                            Some(if view.input.text() != DRAFT {
                                Err("redrawing the focused native composer changed its draft"
                                    .into())
                            } else if view.input.selection() != (7, 9) {
                                Err("redrawing the focused native composer changed its selection"
                                    .into())
                            } else {
                                println!("Hidden AppKit window focused the composer and retained the draft across redraw.");
                                Ok(())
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
                Err("no focused AppKit composer redrew within six seconds".into());
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    Err("AppKit smoke requires macOS")
}
