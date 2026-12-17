use super::*;
use crate::{
    launch::Selection,
    session::{App, Modal},
};
use ycoding_client::{Location, Scope};

const FIRST: &str = "cf3aa01e-85ca-42fd-af3a-dd706075cb34";
const SECOND: &str = "b6559809-6be6-4483-a5a1-5c6046cdfd7b";
const NARROW: (usize, usize) = (80, 24);
const WIDE: (usize, usize) = (110, 50);

fn session(id: &str) -> App {
    let mut app = App::new(
        Location {
            directory: "/tmp/interaction-tui-test".into(),
            workspace_id: None,
        },
        Selection::Exact(id.into()),
    );
    app.id = Some(id.into());
    app.online = true;
    app.fresh = true;
    app
}

fn text(app: &App, size: (usize, usize)) -> String {
    crate::view::frame(app, size)
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn footer_row(app: &App, size: (usize, usize)) -> String {
    crate::view::frame(app, size)
        .lines
        .iter()
        .rev()
        .map(|line| line.text.clone())
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

fn call(job: &Job) -> (&'static str, &Scope, &Value) {
    (job.call.operation, &job.call.scope, &job.call.request)
}

fn settle(app: &mut App, job: Job, data: Value) {
    apply(
        app,
        Outcome {
            serial: job.serial,
            result: Ok(json!({ "data": data })),
        },
    );
}

fn read_with(app: &mut App, data: Value) {
    let job = due(app).expect("status read");
    assert_eq!(
        call(&job),
        (
            "session.interaction.status",
            &Scope::Session("ses_live".into()),
            &json!({"params": {"sessionID": "ses_live"}})
        )
    );
    settle(app, job, data);
}

fn paused() -> Value {
    json!({"state": "paused", "platform": "macos", "generation": FIRST, "label": "Build Settings", "reason": "user_takeover"})
}

fn leader(app: &mut App, key: char) {
    app.press(Key::Ctrl('x'), NARROW);
    app.press(Key::Char(key), NARROW);
}

#[test]
fn status_line_names_platform_target_and_pause_at_both_widths() {
    let mut app = session("ses_live");
    read_with(&mut app, paused());
    for size in [WIDE, NARROW] {
        let footer = footer_row(&app, size);
        assert!(
            footer.contains("macOS paused · Stepped back"),
            "missing status at {size:?}\n{footer}"
        );
    }
    app.modal = Modal::Interaction;
    let frame = text(&app, WIDE);
    for expected in [
        "Live control",
        "macOS control paused · Build Settings",
        "Resume when ready",
        "r Resume",
        "x Stop control",
        "Esc close",
    ] {
        assert!(frame.contains(expected), "missing {expected}\n{frame}");
    }
    assert!(due(&mut app).is_none());

    app.modal = Modal::None;
    invalidate(&mut app, Some("ses_live"));
    read_with(&mut app, json!({"state": "unavailable"}));
    assert!(!footer_row(&app, WIDE).contains("macOS"));
    assert!(!text(&app, WIDE).contains("Live control"));
}

#[test]
fn keyboard_resume_and_stop_send_the_shown_generation_once_and_keep_the_draft() {
    let mut app = session("ses_live");
    app.draft.insert("draft β");
    read_with(&mut app, paused());

    leader(&mut app, 'y');
    leader(&mut app, 'y');
    let resume = due(&mut app).expect("resume");
    assert_eq!(
        call(&resume),
        (
            "session.interaction.resume",
            &Scope::Session("ses_live".into()),
            &json!({"params": {"sessionID": "ses_live"}, "payload": {"generation": FIRST}})
        )
    );
    assert!(due(&mut app).is_none());
    assert!(footer_row(&app, NARROW).contains("Resuming control…"));
    settle(
        &mut app,
        resume,
        json!({"state": "active", "platform": "macos", "generation": FIRST, "label": "Build Settings"}),
    );
    assert!(footer_row(&app, NARROW).contains("macOS active"));

    leader(&mut app, 'y');
    assert!(due(&mut app).is_none());
    leader(&mut app, 'h');
    leader(&mut app, 'h');
    let stop = due(&mut app).expect("stop");
    assert_eq!(
        call(&stop).2,
        &json!({"params": {"sessionID": "ses_live"}, "payload": {"generation": FIRST}})
    );
    assert_eq!(call(&stop).0, "session.interaction.stop");
    assert!(due(&mut app).is_none());
    settle(
        &mut app,
        stop,
        json!({"state": "stopped", "platform": "macos", "generation": FIRST, "reason": "stopped", "cleanup": "pending"}),
    );
    assert!(footer_row(&app, NARROW).contains("macOS stopped · Cleanup pending"));
    leader(&mut app, 'h');
    assert!(due(&mut app).is_none());
    assert_eq!(app.draft.text(), "draft β");
}

#[test]
fn stop_is_reachable_from_the_status_line_without_a_shortcut() {
    let mut app = session("ses_live");
    read_with(
        &mut app,
        json!({"state": "active", "platform": "chrome", "generation": FIRST, "label": "Checkout tab"}),
    );
    let frame = crate::view::frame(&app, NARROW);
    let (row, col) = frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.text
                .find("Chrome active")
                .map(|at| (row, terminal::cell_width(&line.text[..at])))
        })
        .expect("clickable status line");
    app.press(Key::Click { row, col }, NARROW);
    assert!(matches!(app.modal, Modal::Interaction));
    app.press(Key::Char('x'), NARROW);
    let stop = due(&mut app).expect("stop");
    assert_eq!(call(&stop).0, "session.interaction.stop");
    app.press(Key::Escape, NARROW);
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn an_unconfirmed_stop_is_not_resent_and_status_is_read_again() {
    let mut app = session("ses_live");
    read_with(&mut app, paused());
    leader(&mut app, 'h');
    let stop = due(&mut app).expect("stop");
    disconnected(&mut app);
    apply(
        &mut app,
        Outcome {
            serial: stop.serial,
            result: Err("late".into()),
        },
    );
    app.modal = Modal::Interaction;
    assert!(
        text(&app, WIDE).contains("Outcome unknown · status will be read again, nothing resent")
    );
    let next = due(&mut app).expect("read after loss");
    assert_eq!(call(&next).0, "session.interaction.status");
    assert!(due(&mut app).is_none());
}

#[test]
fn status_follows_the_open_session_and_its_own_change_notices() {
    let mut app = session("ses_live");
    read_with(
        &mut app,
        json!({"state": "active", "platform": "macos", "generation": FIRST, "label": "a\u{1b}[31m\u{202e}b"}),
    );
    app.modal = Modal::Interaction;
    let frame = text(&app, WIDE);
    assert!(frame.contains("a\\u{1b}[31m\\u{202e}b") && !frame.contains('\u{1b}'));
    app.modal = Modal::None;

    observe(
        &mut app,
        &json!({"type": "session.interaction.changed", "data": {"sessionID": "ses_other", "generation": SECOND}}),
    );
    assert!(due(&mut app).is_none());
    observe(
        &mut app,
        &json!({"type": "session.interaction.changed", "data": {"sessionID": "ses_live", "generation": SECOND}}),
    );
    let stale = due(&mut app).expect("read after notice");

    app.id = Some("ses_other".into());
    assert!(!footer_row(&app, WIDE).contains("macOS"));
    leader(&mut app, 'h');
    let fresh = due(&mut app).expect("read for the newly opened Session");
    assert_eq!(
        call(&fresh).2,
        &json!({"params": {"sessionID": "ses_other"}})
    );
    settle(
        &mut app,
        stale,
        json!({"state": "active", "platform": "macos", "generation": SECOND, "label": "Wrong Session"}),
    );
    assert!(!footer_row(&app, WIDE).contains("Wrong Session"));
}

fn attended(state: &str) -> Value {
    let mut status = json!({
        "state": state, "platform": "macos", "generation": FIRST, "label": "Selected macOS window",
        "control": "attended", "machine": "Build Mac",
        "task": {"intent": 2, "step": "highlight", "outcome": "verified", "summary": "Parallel jobs slider highlighted", "pendingDecisions": 1}
    });
    if state == "paused" {
        status["reason"] = json!("user_takeover");
    }
    status
}

fn control(job: &Job) -> &Value {
    assert_eq!(job.call.operation, "session.interaction.control");
    &job.call.request["payload"]
}

#[test]
fn live_control_panel_names_machine_mode_step_and_outcome() {
    let mut app = session("ses_live");
    read_with(&mut app, attended("active"));
    assert!(footer_row(&app, WIDE).contains("macOS active · Work with me · Build Mac"));
    app.modal = Modal::Interaction;
    for size in [WIDE, NARROW] {
        let frame = text(&app, size);
        for expected in [
            "macOS control active · Selected macOS window · Work with me",
            "Controlling Build Mac",
            "Step highlight · Verified · Parallel jobs slider highlighted",
            "1 decision pending on the Mac",
            "p Pause",
            "a Stop action",
            "c Correct",
            "x Stop control",
        ] {
            assert!(
                frame.contains(expected),
                "missing {expected} at {size:?}\n{frame}"
            );
        }
        assert!(!frame.contains("r Resume"), "{frame}");
    }
    invalidate(&mut app, None);
    let mut unknown = attended("active");
    unknown["control"] = json!("foreground");
    read_with(&mut app, unknown);
    assert!(text(&app, WIDE).contains("No live control in this Session"));
    assert!(!footer_row(&app, WIDE).contains("macOS"));
}

#[test]
fn live_control_pause_stop_action_and_typed_correction_each_send_once() {
    let mut app = session("ses_live");
    app.draft.insert("keep");
    read_with(&mut app, attended("active"));
    app.modal = Modal::Interaction;

    app.press(Key::Char('p'), NARROW);
    app.press(Key::Char('p'), NARROW);
    let pause = due(&mut app).expect("pause");
    assert_eq!(
        control(&pause),
        &json!({"generation": FIRST, "action": "pause"})
    );
    assert!(due(&mut app).is_none());
    settle(&mut app, pause, attended("paused"));
    assert!(text(&app, WIDE).contains("r Resume") && !text(&app, WIDE).contains("p Pause"));

    app.press(Key::Char('a'), NARROW);
    let stop_action = due(&mut app).expect("stop action");
    assert_eq!(
        control(&stop_action),
        &json!({"generation": FIRST, "action": "stop_action"})
    );
    settle(&mut app, stop_action, attended("paused"));

    app.press(Key::Char('c'), NARROW);
    for key in "Show me x".chars() {
        app.press(Key::Char(key), NARROW);
    }
    app.press(Key::Backspace, NARROW);
    app.press(Key::Backspace, NARROW);
    app.press(Key::Paste(" where it is\u{7}".into()), NARROW);
    assert!(due(&mut app).is_none());
    assert!(text(&app, WIDE).contains("Correction: Show me where it is"));
    app.press(Key::Enter, NARROW);
    app.press(Key::Enter, NARROW);
    let steer = due(&mut app).expect("steer");
    assert_eq!(
        control(&steer),
        &json!({"generation": FIRST, "action": "steer", "text": "Show me where it is", "source": "typed"})
    );
    assert!(due(&mut app).is_none());
    settle(&mut app, steer, attended("paused"));
    assert!(!text(&app, WIDE).contains("Correction: Show me"));

    app.press(Key::Char('c'), NARROW);
    app.press(Key::Char('z'), NARROW);
    app.press(Key::Escape, NARROW);
    assert!(matches!(app.modal, Modal::Interaction));
    assert!(due(&mut app).is_none());
    app.press(Key::Escape, NARROW);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "keep");
}
