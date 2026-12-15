use super::*;
use crate::application::DesktopApplication;
use crate::session_tools::{Output, Progress, Purpose};
use objc2::{
    class, msg_send,
    runtime::{AnyObject, Bool},
};
use std::ffi::{CStr, c_char};
use std::time::Instant;

const SESSION: &str = "ses_goal";
const OBJECTIVE: &str = "Inspect the migration and run the focused checks.";

fn confirm(desktop: &Desktop, title: &str) -> bool {
    unsafe fn button(view: *mut AnyObject, title: &str) -> Option<*mut AnyObject> {
        unsafe {
            let is_button: Bool = msg_send![view, isKindOfClass: class!(NSButton)];
            if is_button.as_bool() {
                let name: *mut AnyObject = msg_send![view, title];
                let utf8: *const c_char = msg_send![name, UTF8String];
                if !utf8.is_null() && CStr::from_ptr(utf8).to_bytes() == title.as_bytes() {
                    return Some(view);
                }
            }
            let children: *mut AnyObject = msg_send![view, subviews];
            let count: usize = msg_send![children, count];
            (0..count).find_map(|index| button(msg_send![children, objectAtIndex: index], title))
        }
    }
    if !desktop.dialog {
        return false;
    }
    unsafe {
        let native = desktop.composer.native_window().cast::<AnyObject>();
        let sheet: *mut AnyObject = msg_send![native, attachedSheet];
        if sheet.is_null() {
            return false;
        }
        let content: *mut AnyObject = msg_send![sheet, contentView];
        if content.is_null() {
            return false;
        }
        let Some(target) = button(content, title) else {
            return false;
        };
        let enabled: Bool = msg_send![target, isEnabled];
        if !enabled.as_bool() {
            return false;
        }
        let _: () = msg_send![target, performClick: std::ptr::null_mut::<AnyObject>()];
        true
    }
}

#[derive(Debug)]
enum Stage {
    Connect,
    Select,
    Generate,
    Draft,
    Compose,
    Replace,
    Receipt,
}

fn advance(
    stage: &mut Stage,
    desktop: &mut Desktop,
    directory: &str,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> Result<bool, String> {
    use session_tools::Event;
    desktop.refresh(window, cx);
    let state = &desktop.state;
    if !state.chat.outbox.is_empty() || state.session_action.uncertain.is_some() {
        return Err("unexpected chat admission or uncertain mutation".into());
    }
    match stage {
        Stage::Connect => {
            let Some(revision) = state.connection.revision() else {
                return Ok(false);
            };
            desktop.application.submit(Intent::SelectSession {
                revision,
                session_id: SESSION.into(),
            })?;
            *stage = Stage::Select;
        }
        Stage::Select => {
            let Some(session) = &state.chat.tool_session else {
                return Ok(false);
            };
            if session.id != SESSION {
                return Err("unexpected fixture Session".into());
            }
            if fs::canonicalize(&session.directory).as_deref().ok()
                != Some(std::path::Path::new(directory))
            {
                return Err("unexpected fixture directory".into());
            }
            let Some(policy) = desktop.current_companion_policy() else {
                return Ok(false);
            };
            if policy.goal.as_ref().map(|g| g.0.as_str()) != Some("Check the parser fixtures") {
                return Err("missing retained fixture Goal".into());
            }
            desktop.open_tools(
                palette::SessionTool::Generation("Draft a migration check".into()),
                false,
                window,
                cx,
            );
            desktop.handle(Action::Tool(Event::Purpose(Purpose::Goal)), window, cx);
            desktop.handle(Action::Tool(Event::Assist(false)), window, cx);
            *stage = Stage::Generate;
        }
        Stage::Generate => {
            if !confirm(desktop, "Confirm") {
                return Ok(false);
            }
            *stage = Stage::Draft;
        }
        Stage::Draft => {
            let Some(Progress::Settled { outcome, .. }) = &state.session_tool else {
                return Ok(false);
            };
            if !matches!(outcome, Ok(Output::Assistance(Some(text))) if text == OBJECTIVE) {
                return Err("runtime did not return the expected generated objective".into());
            }
            desktop.handle(Action::Tool(Event::UseDraft), window, cx);
            desktop.update_inputs();
            if desktop.composer.text() != format!("/goal {OBJECTIVE}")
                || desktop.state.session_action.started != 0
            {
                return Err("Use draft did not retain the generated command".into());
            }
            *stage = Stage::Compose;
        }
        Stage::Compose => {
            desktop.handle(Action::Compose, window, cx);
            if !desktop.dialog {
                return Err("replacement confirmation missing".into());
            }
            *stage = Stage::Replace;
        }
        Stage::Replace => {
            if state.session_action.started != 0
                || desktop.draft.goal().as_deref() != Some(OBJECTIVE)
            {
                return Err("Goal changed before confirmation".into());
            }
            if !confirm(desktop, "Replace goal") {
                return Ok(false);
            }
            *stage = Stage::Receipt;
        }
        Stage::Receipt => {
            let action = &state.session_action;
            if desktop.dialog {
                return Ok(false);
            }
            if action.note.is_some() {
                return Err("Goal was not confirmed by the runtime".into());
            }
            if action.completed == 0 {
                return Ok(false);
            }
            if action.started != 1
                || action.completed != 1
                || !matches!(&action.accepted_goal, Some((owner, text)) if owner == SESSION && text == OBJECTIVE)
                || !desktop.draft.text().is_empty()
            {
                return Err("mismatched receipt or uncleared command".into());
            }
            println!(
                "Desktop: generated Goal → Use draft → AppKit Replace goal → one matching receipt, draft cleared, no outbox"
            );
            return Ok(true);
        }
    }
    println!("Desktop fixture: {stage:?}");
    desktop.update_inputs();
    cx.notify();
    Ok(false)
}

pub fn goal_journey(port: u16) -> Result<(), String> {
    let foreground = Foreground::require("--goal-journey")?;
    let root = fs::canonicalize(".").map_err(|e| e.to_string())?;
    if !root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("goal-autonomy-"))
        || !root.join("store.redb").exists()
    {
        return Err("requires the isolated goal_autonomy test".into());
    }
    let directory = root
        .join("project")
        .to_str()
        .ok_or("invalid directory")?
        .to_owned();
    let path = root.join("desktop.json");
    let endpoint = preferences::SharedOrigin::parse(&format!("http://127.0.0.1:{port}"))
        .map_err(|e| e.to_string())?;
    preferences::Preferences::save(&path, &preferences::Selection::Shared(endpoint))
        .map_err(|e| e.to_string())?;
    let app = Rc::new(
        DesktopApplication::start(
            Arc::new(crate::backend::NativeBackend::new(
                crate::resources::Bundle::new(&root, env!("CARGO_PKG_VERSION")),
            )),
            Arc::new(crate::client::NativeClientFactory::new()),
            path,
            Some(directory.clone()),
        )
        .map_err(|e| e.to_string())?,
    );
    let outcome = Rc::new(RefCell::new(Err("Goal journey exited early".into())));
    let result = outcome.clone();
    foreground.run(move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let bounds = Bounds::centered(None, size(px(1080.), px(840.)), cx);
        let controller = app.clone();
        let window = cx
            .open_window(foreground.window(bounds), move |window, cx| {
                cx.new(|cx| {
                    Root(Some(
                        Desktop::new(controller, root.join("layout.json"), window, cx).unwrap(),
                    ))
                })
            })
            .unwrap();
        cx.spawn(async move |cx| {
            let mut stage = Stage::Connect;
            let start = Instant::now();
            let completion = loop {
                let (tx, rx) = futures_channel::oneshot::channel();
                let step = window.update(cx, |root, window, cx| {
                    let step = advance(&mut stage, root.0.as_mut().unwrap(), &directory, window, cx);
                    window.on_next_frame(move |_, _| {
                        let _ = tx.send(());
                    });
                    step
                });
                match step {
                    Ok(Ok(true)) => break Ok(()),
                    Ok(Ok(false)) => (),
                    Ok(Err(e)) => break Err(e),
                    Err(e) => break Err(format!("Goal window lost at {stage:?}: {e}")),
                }
                let remaining = Duration::from_secs(30).saturating_sub(start.elapsed());
                let timeout = cx.background_executor().timer(remaining);
                if !matches!(futures_util::future::select(rx,timeout).await, futures_util::future::Either::Left((Ok(()), _))) {
                    let snapshot = app.snapshot();
                    let action = &snapshot.session_action;
                    break Err(format!("Goal frame unavailable at {stage:?}: started={}, completed={}, busy={}, connected={}",action.started,action.completed,action.busy,snapshot.connection.revision().is_some()));
                }
            };
            app.shutdown();
            if let Err(error) = &completion {
                eprintln!("{error}");
                std::process::exit(1);
            }
            *result.borrow_mut() = completion;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}
