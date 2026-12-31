use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, PromptButton, PromptHandle, PromptLevel,
    PromptResponse, Render, RenderablePromptHandle, Role, StatefulInteractiveElement, Styled,
    Window, WindowOptions, WindowingRequest, div, prelude::FluentBuilder as _, rgb,
};
use objc2::{
    class, msg_send,
    runtime::{AnyObject, Bool},
};
use std::{
    cell::RefCell,
    ptr,
    rc::Rc,
    time::{Duration, Instant},
};

const ACCESSORY: isize = 1;
const PROHIBITED: isize = 2;
const FRAME: Duration = Duration::from_millis(33);

pub(super) struct Offscreen;
impl gpui::Global for Offscreen {}

pub(super) struct AnswerProbe(pub(super) fn(gpui::Div, usize) -> gpui::Div);
impl gpui::Global for AnswerProbe {}

pub(super) fn options() -> WindowOptions {
    WindowOptions {
        show: false,
        focus: false,
        ..Default::default()
    }
}

struct Confirm {
    title: String,
    detail: Option<String>,
    answers: Vec<String>,
    enter: Option<usize>,
    escape: Option<usize>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for Confirm {}

impl Focusable for Confirm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|confirm, event: &KeyDownEvent, _, cx| {
                let answer = match event.keystroke.key.as_str() {
                    "enter" => confirm.enter,
                    "escape" => confirm.escape,
                    _ => None,
                };
                if let Some(index) = answer {
                    cx.emit(PromptResponse(index));
                    cx.stop_propagation();
                }
            }))
            .bg(rgb(0x101014))
            .text_color(rgb(0xffffff))
            .child(self.title.clone())
            .children(self.detail.clone())
            .children(self.answers.iter().enumerate().map(|(index, label)| {
                div()
                    .when_some(cx.try_global::<AnswerProbe>(), |button, probe| {
                        (probe.0)(button, index)
                    })
                    .id(("offscreen-confirm", index))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .px_3()
                    .py_1()
                    .border_1()
                    .child(label.clone())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PromptResponse(index));
                        cx.stop_propagation();
                    }))
            }))
    }
}

fn confirm(
    _: PromptLevel,
    title: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let view = cx.new(|cx| Confirm {
        title: title.to_owned(),
        detail: detail.map(str::to_owned),
        answers: answers
            .iter()
            .map(|answer| answer.label().to_string())
            .collect(),
        enter: answers
            .first()
            .filter(|answer| !answer.is_cancel())
            .map(|_| 0),
        escape: answers.iter().position(PromptButton::is_cancel),
        focus: cx.focus_handle(),
    });
    handle.with_view(view, window, cx)
}

fn fail(message: &str) -> ! {
    eprintln!("Offscreen fixture: {message}");
    std::process::exit(1)
}

fn watch_activation() {
    unsafe {
        let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        for name in [
            c"NSApplicationWillBecomeActiveNotification",
            c"NSApplicationDidBecomeActiveNotification",
            c"NSWindowDidBecomeKeyNotification",
            c"NSWindowDidBecomeMainNotification",
            c"NSWindowDidChangeOcclusionStateNotification",
        ] {
            let notification: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()];
            let observer = block2::RcBlock::new(move |event: *mut AnyObject| {
                if name == c"NSWindowDidChangeOcclusionStateNotification" {
                    let window: *mut AnyObject = msg_send![event, object];
                    let visible: Bool = msg_send![window, isVisible];
                    if !visible.as_bool() {
                        return;
                    }
                }
                fail(&name.to_string_lossy());
            });
            let token: *mut AnyObject = msg_send![center, addObserverForName: notification,
                object: ptr::null_mut::<AnyObject>(), queue: ptr::null_mut::<AnyObject>(),
                usingBlock: &*observer];
            if token.is_null() {
                fail("could not monitor AppKit activation");
            }
        }
    }
}

fn check_windows(display: bool) -> isize {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let policy: isize = msg_send![app, activationPolicy];
        let active: Bool = msg_send![app, isActive];
        if active.as_bool() || !matches!(policy, ACCESSORY | PROHIBITED) {
            fail(&format!(
                "unexpected AppKit state: policy={policy}, active={}",
                active.as_bool()
            ));
        }
        let windows: *mut AnyObject = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        for index in 0..count {
            let window: *mut AnyObject = msg_send![windows, objectAtIndex: index];
            let visible: Bool = msg_send![window, isVisible];
            let key: Bool = msg_send![window, isKeyWindow];
            let main: Bool = msg_send![window, isMainWindow];
            if visible.as_bool() || key.as_bool() || main.as_bool() {
                fail("a fixture window became visible, key or main");
            }
            if !display {
                continue;
            }
            let content: *mut AnyObject = msg_send![window, contentView];
            let Some(content) = content.as_ref() else {
                continue;
            };
            let views: *mut AnyObject = msg_send![content, subviews];
            let n: usize = msg_send![views, count];
            for i in 0..n {
                let view: *mut AnyObject = msg_send![views, objectAtIndex: i];
                let layer: *mut AnyObject = msg_send![view, layer];
                let Some(layer) = layer.as_ref() else {
                    continue;
                };
                let metal: Bool = msg_send![layer, isKindOfClass: class!(CAMetalLayer)];
                if metal.as_bool() {
                    let _: () = msg_send![layer, display];
                    break;
                }
            }
        }
        policy
    }
}

pub(super) fn run(
    outcome: Rc<RefCell<Result<(), String>>>,
    start: impl FnOnce(&mut App) + 'static,
) {
    watch_activation();
    gpui_platform::application()
        .with_windowing(WindowingRequest::Headless)
        .run(move |cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            cx.set_global(Offscreen);
            cx.set_prompt_builder(confirm);
            cx.on_app_quit(move |_| {
                check_windows(false);
                if let Err(error) = &*outcome.borrow() {
                    fail(error);
                }
                std::future::ready(())
            })
            .detach();
            cx.spawn(async move |cx| {
                let launch = Instant::now();
                while check_windows(false) != ACCESSORY {
                    if launch.elapsed() >= Duration::from_secs(2) {
                        fail("AppKit did not enter accessory mode before window creation");
                    }
                    cx.background_executor().timer(FRAME).await;
                }
                cx.update(start);
                check_windows(false);
                loop {
                    cx.background_executor().timer(FRAME).await;
                    check_windows(true);
                }
            })
            .detach();
        });
}
