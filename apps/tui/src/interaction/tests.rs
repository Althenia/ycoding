use super::*;
use crate::{
    launch::Selection,
    session::{App, Modal},
};
use ycoding_client::{Location, Scope};

#[cfg(target_os = "macos")]
mod stream;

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
    let frame = crate::view::frame(app, size);
    let (width, height) = size;
    let start = if width >= 119 && height >= 32 {
        (width / 5).clamp(25, 39) + 4
    } else {
        2
    };
    terminal::cells(&frame.lines[height - 3], width)[start..]
        .iter()
        .map(|(_, ch)| ch.as_str())
        .collect()
}

fn call(job: &Job) -> (&'static str, &Scope, &Value) {
    (job.call.operation, &job.call.scope, &job.call.request)
}

fn settle(app: &mut App, job: Job, data: Value) {
    apply(
        app,
        Outcome {
            pill: job.pill,
            lost: false,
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
fn background_window_pause_names_the_recovery_without_claiming_takeover() {
    let mut app = session("ses_live");
    let mut status = paused();
    status["reason"] = json!("foreground_required");
    let mut explicit = status.clone();
    explicit["control"] = json!("background");
    assert_eq!(
        read_status(&explicit).unwrap().instruction().as_deref(),
        Some("Switch away from the app, then Resume")
    );
    read_with(&mut app, status);
    for size in [WIDE, NARROW] {
        let footer = footer_row(&app, size);
        assert!(footer.contains("Window needs attention"), "{footer}");
        app.modal = Modal::Interaction;
        let body = text(&app, size);
        assert!(
            body.contains("Switch away from the app, then Resume"),
            "{body}"
        );
        assert!(body.contains("x Stop control") && body.contains("r Resume"));
        assert!(!body.contains("You have control") && !body.contains("bring the target"));
        app.modal = Modal::None;
    }
    assert!(due(&mut app).is_none());
}

#[test]
fn status_line_names_platform_target_and_pause_at_both_widths() {
    let mut app = session("ses_live");
    read_with(&mut app, paused());
    for size in [WIDE, NARROW] {
        let footer = footer_row(&app, size);
        assert!(
            footer.starts_with("macOS paused · Stepped back"),
            "missing status at {size:?}\n{footer}"
        );
    }
    app.modal = Modal::Interaction;
    let frame = text(&app, WIDE);
    for expected in [
        "Live control",
        "macOS control paused · Build Settings",
        "Resume when ready",
        "You have control",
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
            pill: false,
            lost: false,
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
    assert!(footer_row(&app, WIDE).starts_with("macOS active · Work with me · Build Mac"));
    let frame = crate::view::frame(&app, NARROW);
    let shown = terminal::cells(&frame.lines[21], 80);
    let label = shown[2..40]
        .iter()
        .map(|(_, ch)| ch.as_str())
        .collect::<String>();
    assert_eq!(label, "macOS active · Work with me · Build M…");
    assert_eq!(shown[2].0.foreground_color, Some(INFO));
    let hit = app
        .page_spots
        .borrow()
        .iter()
        .find(|spot| {
            matches!(
                spot.intent,
                crate::atelier::Intent::Run(crate::palette::Command::Interaction)
            )
        })
        .cloned()
        .expect("Live control target");
    assert_eq!((hit.row, hit.cols), (21, 2..40));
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

#[test]
fn live_control_shows_disabled_voice_state_and_refuses_start() {
    let mut app = session("ses_live");
    let issue = "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json.";
    app.capabilities = crate::meeting::Capabilities::from_value(json!({
        "voice_enabled": false,
        "voice_configured": false,
        "voice_provider": "openai",
        "voice_setup_issue": issue,
    }));
    app.modal = Modal::Interaction;
    let rendered = text(&app, NARROW);
    assert!(
        rendered.contains("Start Live Control voice [disabled]"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Voice is off. Set voice.enable to true"),
        "{rendered}"
    );
    assert_eq!(app.probe(Key::Char('v'), NARROW), "none");
    assert_eq!(app.interaction.notice.as_deref(), Some(issue));
    assert!(text(&app, NARROW).contains("Shared"));
}

#[test]
fn live_control_shares_ready_voice_config_and_toggles_start_and_stop() {
    let mut app = session("ses_live");
    app.capabilities = crate::meeting::Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "google",
        "voice_profile": "work-google",
    }));
    app.modal = Modal::Interaction;
    let rendered = text(&app, NARROW);
    assert!(
        rendered.contains("v Start Live Control voice · Google Live · work-google"),
        "{rendered}"
    );
    assert_eq!(app.probe(Key::Char('v'), NARROW), "voice start");
    assert!(app.interaction.notice.is_none());
}

#[test]
fn live_control_missing_profile_renders_full_setup_issue_after_press() {
    let mut app = session("ses_live");
    let issue = "voice.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set voice.openai.profile in ycoding.json.";
    app.capabilities = crate::meeting::Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": false,
        "voice_provider": "openai",
        "voice_setup_issue": issue,
    }));
    app.modal = Modal::Interaction;
    let size = (40, 20);
    assert_eq!(app.probe(Key::Char('v'), size), "none");
    let rendered = text(&app, size);
    let unwrapped = rendered.lines().map(|line| line.trim()).collect::<String>();
    let target = issue.split_whitespace().collect::<String>();
    assert!(
        unwrapped
            .split_whitespace()
            .collect::<String>()
            .contains(&target),
        "expected full setup_issue in narrow Live Control panel:\n{rendered}"
    );
    assert!(rendered.contains("OpenAI Live profile unset"), "{rendered}");
}

#[test]
fn live_control_footer_omits_idle_voice_and_meeting_badges() {
    let mut app = session("ses_live");
    app.capabilities = crate::meeting::Capabilities::from_value(json!({
        "enabled": false,
        "configured": false,
        "default_provider": "google",
        "voice_enabled": false,
        "voice_configured": false,
        "voice_provider": "openai",
    }));
    read_with(
        &mut app,
        json!({
            "state": "active",
            "platform": "macos",
            "generation": FIRST,
            "mode": "work_with_me",
            "machine": "studio",
        }),
    );
    let row = footer_row(&app, (160, 40));
    assert!(row.starts_with("macOS active · studio"), "{row}");
    assert!(!row.contains("Voice: disabled"), "{row}");
    assert!(!row.contains("Meeting: disabled"), "{row}");
}

#[test]
fn live_control_uses_voice_route_label_and_never_displays_token() {
    let token = "a".repeat(64);
    let mut app = session("ses_live");
    app.capabilities = crate::meeting::Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "google",
        "voice_profile": "legacy-hidden",
        "voice_routes": {
            "revision": "b".repeat(64),
            "choices": [
                {
                    "provider": "google",
                    "label": "Room Route",
                    "model": "gemini-4-live",
                    "token": token,
                    "selected": true
                }
            ]
        }
    }));
    app.modal = Modal::Interaction;
    let rendered = text(&app, NARROW);
    assert!(
        rendered.contains("v Start Live Control voice · Google Live · Room Route"),
        "{rendered}"
    );
    assert!(!rendered.contains(&token), "{rendered}");
    assert!(!rendered.contains("legacy-hidden"), "{rendered}");
    assert_eq!(app.probe(Key::Char('v'), NARROW), "voice start");
}

#[test]
fn live_control_takeover_displays_stepped_back_and_resumes_with_generation() {
    let mut app = session("ses_live");
    read_with(
        &mut app,
        json!({
            "state": "paused",
            "reason": "user_takeover",
            "platform": "macos",
            "generation": FIRST,
            "control": "attended",
            "machine": "studio",
        }),
    );
    app.modal = Modal::Interaction;
    let rendered = text(&app, NARROW);
    assert!(rendered.contains("Resume when ready"), "{rendered}");
    let row = footer_row(&app, (160, 40));
    assert!(
        row.starts_with("macOS paused · Stepped back · Work with me · studio"),
        "{row}"
    );
    app.press(Key::Char(INTERACTION_RESUME), NARROW);
    let job = due(&mut app).expect("resume job");
    let (op, _, payload) = call(&job);
    assert_eq!(op, "session.interaction.resume");
    assert_eq!(
        payload,
        &json!({"params": {"sessionID": "ses_live"}, "payload": {"generation": FIRST}})
    );
}

fn assert_stop_is_sendable(app: &mut App) {
    assert!(can_stop(app));
    leader(app, 'h');
    let stop = due(app).expect("stop");
    assert_eq!(call(&stop).0, "session.interaction.stop");
    assert_eq!(call(&stop).2["payload"]["generation"], FIRST);
}

#[test]
fn stop_stays_sendable_after_resume_and_after_a_status_read_fails() {
    let mut app = session("ses_live");
    read_with(&mut app, paused());
    app.modal = Modal::Interaction;
    app.press(Key::Char(INTERACTION_RESUME), NARROW);
    let resume = due(&mut app).expect("resume");
    assert!(can_stop(&app));
    settle(&mut app, resume, attended("active"));
    assert!(can_stop(&app));
    invalidate(&mut app, Some("ses_live"));
    let read = due(&mut app).expect("read");
    apply(
        &mut app,
        Outcome {
            pill: false,
            lost: false,
            serial: read.serial,
            result: Err("unreadable".into()),
        },
    );
    let unavailable = text(&app, WIDE);
    assert!(unavailable.contains("Status unavailable · unreadable"));
    assert!(unavailable.contains("x Stop control") && !unavailable.contains("p Pause"));
    for key in ['r', 'p', 'a', 'c'] {
        app.press(Key::Char(key), WIDE);
        assert!(due(&mut app).is_none() && app.interaction.correction.is_none());
    }
    app.modal = Modal::None;
    assert!(!footer_row(&app, WIDE).contains("macOS"));
    assert_stop_is_sendable(&mut app);
}

#[test]
fn stop_stays_sendable_after_pause_stop_action_and_a_correction() {
    for action in [
        INTERACTION_PAUSE,
        INTERACTION_STOP_ACTION,
        INTERACTION_CORRECT,
    ] {
        let mut app = session("ses_live");
        read_with(&mut app, attended("active"));
        app.modal = Modal::Interaction;
        app.press(Key::Char(action), NARROW);
        if action == INTERACTION_CORRECT {
            app.press(Key::Char('x'), NARROW);
            app.press(Key::Enter, NARROW);
        }
        let sent = due(&mut app).expect("control");
        assert!(can_stop(&app));
        apply(
            &mut app,
            Outcome {
                pill: false,
                lost: false,
                serial: sent.serial,
                result: Err("unconfirmed".into()),
            },
        );
        app.modal = Modal::None;
        assert!(can_stop(&app));
    }
}

#[test]
fn stop_stays_offered_when_the_connection_returns() {
    let mut app = session("ses_live");
    read_with(&mut app, paused());
    disconnected(&mut app);
    assert_stop_is_sendable(&mut app);
}

#[cfg(target_os = "macos")]
fn pill_app(claims: &std::path::Path) -> App {
    let mut app = session("ses_live");
    app.interaction.claims = Some(claims.to_path_buf());
    read_with(&mut app, json!({"state": "unavailable"}));
    app
}

#[cfg(target_os = "macos")]
fn claims(name: &str) -> std::path::PathBuf {
    let directory =
        std::env::temp_dir().join(format!("ycoding-pill-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    directory
}

#[cfg(target_os = "macos")]
fn open(app: &mut App, capabilities: Value) {
    leader_free_open(app);
    let job = due(app).expect("capabilities");
    assert_eq!(call(&job).0, "session.interaction.capabilities");
    settle(app, job, capabilities);
}

#[cfg(target_os = "macos")]
fn leader_free_open(app: &mut App) {
    app.modal = Modal::Interaction;
    open_pill(app);
}

#[cfg(target_os = "macos")]
fn changed(action: &str) -> Value {
    json!({"type": "session.interaction.changed", "data": {"sessionID": "ses_live", "generation": FIRST, "pillAction": action}})
}

#[cfg(target_os = "macos")]
#[test]
fn a_press_reads_capabilities_then_reveals_once_and_only_the_opener_takes_its_buttons() {
    let directory = claims("open");
    let mut app = pill_app(&directory);
    assert!(due(&mut app).is_none());
    open(&mut app, json!({"pill": true, "capabilities": {}}));
    open_pill(&mut app);
    let job = due(&mut app).expect("reveal");
    assert_eq!(
        call(&job),
        (
            "session.interaction.request",
            &Scope::Session("ses_live".into()),
            &json!({"params": {"sessionID": "ses_live"}, "payload": {"platform": "macos", "control": "attended"}, "revealOnly": true})
        )
    );
    settle(&mut app, job, json!({"state": "unavailable"}));
    assert!(due(&mut app).is_none());
    assert!(!text(&app, WIDE).contains("control active"));
    assert!(opened_here(&app));
    ycoding_client::interaction::claim_pill(&directory, "ses_live", "desktop:1").unwrap();
    assert!(!opened_here(&app));
    observe(&mut app, &changed("listen"));
    assert!(!take_listen(&mut app));
}

#[cfg(target_os = "macos")]
#[test]
fn a_refusal_names_the_reason_and_nothing_is_revealed_or_repeated() {
    let directory = claims("refused");
    let mut app = pill_app(&directory);
    open(
        &mut app,
        json!({"pill": false, "capabilities": {"screenRecording": "missing"}}),
    );
    assert!(due(&mut app).is_none());
    let shown = text(&app, WIDE);
    assert!(
        shown.contains("Screen Recording access is missing"),
        "{shown}"
    );
    assert!(!shown.contains("Accessibility access"), "{shown}");
    assert!(shown.contains("Mac helper"), "{shown}");
    app.press(Key::Char('o'), WIDE);
    assert!(take_browse(&mut app).is_some_and(|url| url.ends_with("Privacy_ScreenCapture")));
    focused(&mut app);
    let job = due(&mut app).expect("read again");
    assert_eq!(call(&job).0, "session.interaction.capabilities");
    settle(&mut app, job, json!({"pill": true, "capabilities": {}}));
    assert!(due(&mut app).is_none());
    leader_free_open(&mut app);
    let job = due(&mut app).expect("capabilities");
    settle(&mut app, job, json!({"pill": true, "capabilities": {}}));
    let job = due(&mut app).expect("reveal");
    apply(
        &mut app,
        Outcome {
            pill: true,
            lost: true,
            serial: job.serial,
            result: Err("session.interaction.request timed out".into()),
        },
    );
    assert!(due(&mut app).is_none());
    assert!(text(&app, WIDE).contains("Not confirmed"));
    assert!(!opened_here(&app));
}

#[cfg(target_os = "macos")]
#[test]
fn a_remote_runtime_and_a_reconnect_send_no_pill_request() {
    let directory = claims("remote");
    let mut app = pill_app(&directory);
    disconnected(&mut app);
    read_with(&mut app, json!({"state": "unavailable"}));
    assert!(due(&mut app).is_none());
    app.remote_runtime = true;
    leader_free_open(&mut app);
    assert!(due(&mut app).is_none());
    assert!(text(&app, WIDE).contains("only on the Mac"));
}

#[cfg(target_os = "macos")]
mod microphone {
    use super::*;

    fn background(state: &str) -> Value {
        let mut status =
            json!({"state":state,"platform":"macos","generation":FIRST,"label":"Build Settings"});
        if state == "paused" {
            status["reason"] = json!("user_takeover");
        }
        status
    }

    fn attached(name: &str, status: &Value) -> App {
        let mut app = session("ses_live");
        app.interaction.claims = Some(claims(name));
        app.capabilities = crate::meeting::Capabilities::from_value(json!({
            "voice_enabled":true, "voice_configured":true,
            "voice_provider":"google", "voice_profile":"chat-only"
        }));
        app.draft.insert("keep my typed draft");
        read_with(&mut app, status.clone());
        assert!(due(&mut app).is_none());
        app
    }

    fn next(app: &mut App, status: &Value) -> Option<Job> {
        assert!(
            !take_listen(app),
            "a pill press must never start cloud voice chat"
        );
        assert!(!app.voice.is_active());
        let job = due(app)?;
        if job.call.operation != "session.interaction.status" {
            return Some(job);
        }
        assert_eq!(job.call.scope, Scope::Session("ses_live".into()));
        assert_eq!(job.call.request, json!({"params":{"sessionID":"ses_live"}}));
        settle(app, job, status.clone());
        assert!(!take_listen(app));
        due(app)
    }

    fn press(app: &mut App, status: &Value) -> Job {
        observe(app, &changed("listen"));
        let job =
            next(app, status).expect("the attached mic must resolve local speech without a reveal");
        assert_eq!(
            call(&job),
            (
                "session.interaction.capabilities",
                &Scope::Session("ses_live".into()),
                &json!({"params":{"sessionID":"ses_live"}})
            )
        );
        job
    }

    #[test]
    fn attached_mic_active_and_paused_press_once_without_reveal_or_cloud_chat() {
        for state in ["active", "paused"] {
            let status = background(state);
            let mut app = attached(&format!("mic-{state}"), &status);
            assert!(!opened_here(&app));
            let capabilities = press(&mut app, &status);
            observe(&mut app, &changed("listen"));
            assert!(
                next(&mut app, &status).is_none(),
                "duplicate startup for {state}"
            );
            settle(
                &mut app,
                capabilities,
                json!({"pill":true,"speech":{"input":"off","output":"silent"}}),
            );
            let failure =
                next(&mut app, &status).expect("the pill must explain why speech cannot start");
            let (operation, scope, request) = call(&failure);
            assert_eq!(operation, "session.interaction.request");
            assert_eq!(scope, &Scope::Session("ses_live".into()));
            let reason = request["pillAudio"]["text"].as_str().unwrap();
            assert!(
                reason.to_ascii_lowercase().contains("off") && reason.chars().count() <= 160,
                "{reason}"
            );
            assert_eq!(
                request,
                &json!({"params":{"sessionID":"ses_live"},"payload":{"platform":"macos","control":"attended"},"pillAudio":{"generation":FIRST,"phase":"failed","text":reason}})
            );
            settle(&mut app, failure, status.clone());
            assert!(next(&mut app, &status).is_none());
            assert_eq!(app.draft.text(), "keep my typed draft");
            assert!(matches!(app.modal, Modal::None));
            if state == "paused" {
                app.modal = Modal::Interaction;
                for size in [NARROW, WIDE] {
                    let shown = text(&app, size);
                    assert!(
                        shown.contains("macOS control paused")
                            && shown.contains("r Resume")
                            && shown.contains("x Stop control"),
                        "{shown}"
                    );
                }
            }
        }
    }

    #[test]
    fn attached_mic_stop_preempts_startup_and_late_capabilities_do_not_replay() {
        let status = background("paused");
        let mut app = attached("mic-stop", &status);
        let pending = press(&mut app, &status);
        assert_stop_is_sendable(&mut app);
        settle(
            &mut app,
            pending,
            json!({"pill":true,"speech":{"input":"off","output":"silent"}}),
        );
        assert!(due(&mut app).is_none());
        disconnected(&mut app);
        read_with(&mut app, status.clone());
        assert!(next(&mut app, &status).is_none());
        assert_eq!(app.draft.text(), "keep my typed draft");
    }

    #[test]
    fn attached_mic_rejects_stale_pending_remote_unrelated_and_competing_presses() {
        for case in [
            "stale",
            "pending",
            "remote",
            "unrelated",
            "expired",
            "competing",
        ] {
            let status = match case {
                "pending" => json!({"state":"pending","platform":"macos","generation":FIRST}),
                "expired" => {
                    json!({"state":"stopped","platform":"macos","generation":FIRST,"reason":"expired","cleanup":"complete"})
                }
                _ => background("active"),
            };
            let mut app = attached(&format!("mic-{case}"), &status);
            let mut event = changed("listen");
            match case {
                "stale" => event["data"]["generation"] = json!(SECOND),
                "remote" => app.remote_runtime = true,
                "unrelated" => event["data"]["sessionID"] = json!("ses_other"),
                "competing" => ycoding_client::interaction::claim_pill(
                    app.interaction.claims.as_deref().unwrap(),
                    "ses_live",
                    "desktop:1",
                )
                .unwrap(),
                _ => {}
            }
            observe(&mut app, &event);
            assert!(
                next(&mut app, &status).is_none(),
                "unexpected mic request: {case}"
            );
            assert_eq!(app.draft.text(), "keep my typed draft");
        }
    }

    #[test]
    fn attached_mic_an_opener_claim_never_authorizes_a_previous_generation() {
        let status = background("active");
        let mut app = attached("mic-opener", &json!({"state":"unavailable"}));
        open(&mut app, json!({"pill":true}));
        let reveal = due(&mut app).unwrap();
        assert_eq!(reveal.call.request["revealOnly"], true);
        settle(&mut app, reveal, json!({"state":"unavailable"}));
        assert!(opened_here(&app));
        invalidate(&mut app, None);
        read_with(&mut app, status.clone());
        let mut stale = changed("listen");
        stale["data"]["generation"] = json!(SECOND);
        observe(&mut app, &stale);
        assert!(next(&mut app, &status).is_none());
        assert_eq!(app.probe(Key::Char('v'), NARROW), "voice start");
    }
}
