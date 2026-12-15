use super::*;
use crate::{launch::Selection, testing, view};
use ycoding_protocol::{OPERATIONS, domain_json, limits};

const SIZE: (usize, usize) = (80, 24);

fn app() -> App {
    let mut app = App::new(
        Location {
            directory: "/repo".into(),
            workspace_id: Some("work".into()),
        },
        Selection::Exact("ses_room".into()),
    );
    app.online = true;
    app.fresh = true;
    app.agents = vec![json!({"id":"build"}), json!({"id":"review"})];
    app.draft.insert("private code review");
    app
}

fn frame(app: &App) -> String {
    testing::grid(&view::frame(app, SIZE)).rows().join("\n")
}

fn room(phase: &str, revision: u64) -> Value {
    json!({"meeting_id":"meet_1","session_id":"ses_room","phase":phase,"revision":revision,"muted":false,"speaking_enabled":phase == "listening","mode":"when-addressed","speaking":false,"dropped_audio_ms":0})
}

fn take(app: &mut App, name: &str) -> Job {
    let job = due(app, Instant::now()).unwrap_or_else(|| panic!("missing {name}"));
    assert_eq!(job.call.operation, name);
    assert_eq!(
        job.call.scope,
        if name == "session.switchAgent" {
            Scope::Session("ses_room".into())
        } else {
            Scope::Location(app.location.clone())
        }
    );
    let descriptor = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == name)
        .unwrap();
    domain_json::encode(
        &descriptor.request_type,
        &wire::encode(job.call.request.clone()),
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap();
    assert!(due(app, Instant::now() + Duration::from_secs(10)).is_none());
    job
}

fn reply(app: &mut App, job: Job, value: Value) -> Option<String> {
    let descriptor = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == job.call.operation)
        .unwrap();
    let bytes = domain_json::encode(
        &descriptor.result_type,
        &wire::encode(value),
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap();
    let result =
        wire::decode(domain_json::decode(&descriptor.result_type, &bytes).unwrap()).unwrap();
    apply(
        app,
        Outcome {
            serial: job.serial,
            result: Ok(result),
        },
    )
}

fn press(app: &mut App, item: Item) {
    let items = presentation::items(&app.meeting);
    app.meeting.selected = items.iter().position(|i| *i == item).unwrap();
    app.press(Key::Enter, SIZE);
}

fn live() -> App {
    let mut app = app();
    open(&mut app, false);
    let job = take(&mut app, "meeting.snapshot");
    reply(&mut app, job, room("listening", 1));
    app
}

fn setup() -> App {
    let mut app = app();
    open(&mut app, true);
    let job = take(&mut app, "meeting.capabilities");
    reply(
        &mut app,
        job,
        json!({"enabled":true,"configured":true,"providers":["openai","google"],"default_provider":"openai"}),
    );
    app.press(
        Key::Paste("https://meet.google.com/abc-defg-hij".into()),
        SIZE,
    );
    app
}

#[test]
fn invalid_meet_link_does_not_start_a_private_session_or_request_admission() {
    let mut app = setup();
    app.press(Key::Paste("?authuser=1".into()), SIZE);
    press(&mut app, Item::Join);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("Google Meet link or code"));
}

#[test]
fn new_meeting_waits_for_one_join_then_switches_agent_and_requests_admission() {
    let mut app = setup();
    assert!(due(&mut app, Instant::now()).is_none());
    let text = frame(&app);
    assert!(text.contains("Visible self-hosted participant"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.contains("Speak enabled") && line.contains("Off")),
        "{text}"
    );
    press(&mut app, Item::Agent);
    press(&mut app, Item::Provider);
    for (item, value) in [
        (Item::Profile, "test-profile"),
        (Item::Model, "voice-model"),
        (Item::Voice, "sample"),
    ] {
        app.meeting.selected = presentation::items(&app.meeting)
            .iter()
            .position(|i| *i == item)
            .unwrap();
        app.press(Key::Paste(value.into()), SIZE);
    }
    press(&mut app, Item::Join);
    let job = take(&mut app, "meeting.start");
    let id = job.call.request["request_id"].clone();
    assert_eq!(
        job.call.request,
        json!({"request_id":id,"query":{},"live_model":"voice-model","live_profile":"test-profile","voice":"sample","live_provider":"google"})
    );
    assert_eq!(reply(&mut app, job, room("ready", 1)), None);
    let job = take(&mut app, "session.switchAgent");
    assert_eq!(
        job.call.request,
        json!({"params":{"sessionID":"ses_room"},"payload":{"agent":"review"}})
    );
    assert!(reply(&mut app, job, json!({"data":{}})).is_none());
    let job = take(&mut app, "meeting.join");
    let join_id = &job.call.request["request_id"];
    assert_ne!(join_id, &id);
    assert_eq!(
        job.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":join_id,"mode":"when-addressed","meet":"https://meet.google.com/abc-defg-hij","speaking_enabled":false})
    );
    assert!(frame(&app).contains("Requesting admission"));
    assert_eq!(
        reply(&mut app, job, room("waiting", 2)).as_deref(),
        Some("ses_room")
    );
    app.press(Key::Escape, SIZE);
    let text = frame(&app);
    assert!(text.contains("Private · /meetings · waiting"), "{text}");
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn starting_private_work_and_reopening_a_valid_room_never_join() {
    let mut app = setup();
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    assert!(reply(&mut app, start, room("ready", 1)).is_none());
    let switch = take(&mut app, "session.switchAgent");
    assert_eq!(
        reply(&mut app, switch, json!({"data":{}})).as_deref(),
        Some("ses_room")
    );
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Escape, SIZE);
    open(&mut app, false);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, room("ready", 1));
    let text = frame(&app);
    assert!(
        text.contains("abc-defg-hij") && text.contains("Join Google Meet"),
        "{text}"
    );
    assert!(due(&mut app, Instant::now() + Duration::from_secs(10)).is_none());
}

#[test]
fn ready_room_opens_read_only_and_joins_once_on_enter_with_speech_still_off() {
    let mut app = app();
    open(&mut app, false);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, room("ready", 1));
    let caps = take(&mut app, "meeting.capabilities");
    reply(
        &mut app,
        caps,
        json!({"enabled":true,"configured":true,"providers":["openai"]}),
    );
    assert!(due(&mut app, Instant::now()).is_none());
    for _ in 0..3 {
        app.press(Key::Down, SIZE);
    }
    app.press(Key::Paste("abc-defg-hij".into()), SIZE);
    app.press(Key::Down, SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    app.press(Key::Down, SIZE);
    let text = frame(&app);
    assert!(text.contains("Active"), "{text}");
    assert!(
        text.lines().any(|line| line.contains('▌')
            && line.contains("Join Google Meet")
            && line.contains("Visible")),
        "{text}"
    );
    app.press(Key::Repeat(Box::new(Key::Enter)), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    let join = take(&mut app, "meeting.join");
    assert_eq!(
        join.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":join.call.request["request_id"],
            "mode":"active","meet":"abc-defg-hij","speaking_enabled":false})
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    let mut joining = room("joining", 2);
    joining["mode"] = json!("active");
    reply(&mut app, join, joining);
    let now = refresh_at(&app).unwrap();
    let snapshot = due(&mut app, now).unwrap();
    assert_eq!(snapshot.call.operation, "meeting.snapshot");
    let mut denied = room("denied", 3);
    denied["reason"] = json!("Host declined admission");
    reply(&mut app, snapshot, denied);
    let text = frame(&app);
    assert!(
        text.contains("Google Meet · denied")
            && text.contains("Host declined admission")
            && text.contains("Private chat")
            && !text.contains("Join Google Meet"),
        "{text}"
    );
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn agent_refusal_preserves_created_private_session_without_join_or_prompt() {
    let mut app = setup();
    app.meeting.caps["configured"] = json!(false);
    press(&mut app, Item::Join);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("Set up the host participant"));
    press(&mut app, Item::Start);
    let job = take(&mut app, "meeting.start");
    assert!(reply(&mut app, job, room("ready", 1)).is_none());
    let agent = take(&mut app, "session.switchAgent");
    assert!(
        apply(
            &mut app,
            Outcome {
                serial: agent.serial,
                result: Err("Agent unavailable".into())
            }
        )
        .is_none()
    );
    let snapshot = take(&mut app, "meeting.snapshot");
    assert_eq!(snapshot.call.request["meeting_id"], "meet_1");
    reply(&mut app, snapshot, room("ready", 1));
    let text = frame(&app);
    assert!(
        text.contains("Agent unavailable")
            && text.contains("Retry agent")
            && !text.contains("Private chat")
            && !text.contains("Join Google Meet"),
        "{text}"
    );
    assert!(matches!(activate(&mut app, Item::Chat), Next::None));
    app.meeting.caps["configured"] = json!(true);
    activate(&mut app, Item::Join);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    let retry = take(&mut app, "session.switchAgent");
    assert_eq!(
        retry.call.request,
        json!({"params":{"sessionID":"ses_room"},"payload":{"agent":"build"}})
    );
    assert_eq!(
        reply(&mut app, retry, json!({"data":{}})).as_deref(),
        Some("ses_room")
    );
    assert!(matches!(activate(&mut app,Item::Chat),Next::Chat(id) if id=="ses_room"));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn disconnected_agent_switch_does_not_attach_to_another_room() {
    let mut app = setup();
    press(&mut app, Item::Join);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, room("ready", 1));
    let stale = take(&mut app, "session.switchAgent");
    app.meeting.disconnected();
    let refresh = take(&mut app, "meeting.snapshot");
    reply(&mut app, refresh, room("ready", 1));
    assert!(reply(&mut app, stale, json!({"data":{}})).is_none());
    assert!(frame(&app).contains("Retry agent"));
    open(&mut app, false);
    let current = take(&mut app, "meeting.snapshot");
    let mut replacement = room("ready", 1);
    replacement["meeting_id"] = json!("meet_2");
    replacement["session_id"] = json!("ses_other");
    reply(&mut app, current, replacement);
    assert!(!frame(&app).contains("Retry agent"));
    assert!(matches!(activate(&mut app,Item::Chat),Next::Chat(id) if id=="ses_other"));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn invalid_voice_labels_are_never_rendered_or_dispatched() {
    for (item, bad) in [
        (Item::Model, "https://example.invalid"),
        (Item::Profile, "sk-not-a-profile"),
        (Item::Voice, "AIza-not-a-voice"),
        (Item::Profile, "Bearer placeholder"),
        (Item::Profile, "user@example.invalid"),
    ] {
        let mut app = setup();
        app.meeting.selected = presentation::items(&app.meeting)
            .iter()
            .position(|i| *i == item)
            .unwrap();
        app.press(Key::Paste(bad.into()), SIZE);
        assert!(!frame(&app).contains(bad));
        press(&mut app, Item::Start);
        assert!(due(&mut app, Instant::now()).is_none());
        assert!(frame(&app).contains("Invalid label"));
        press(&mut app, Item::Join);
        assert!(due(&mut app, Instant::now()).is_none());
        app.meeting.selected = presentation::items(&app.meeting)
            .iter()
            .position(|i| *i == item)
            .unwrap();
        app.press(Key::Backspace, SIZE);
        app.press(Key::Paste("valid-name".into()), SIZE);
        press(&mut app, Item::Start);
        let start = take(&mut app, "meeting.start");
        assert_eq!(
            start.call.request[match item {
                Item::Profile => "live_profile",
                Item::Model => "live_model",
                _ => "voice",
            }],
            "valid-name"
        );
    }
}

#[test]
fn reviewed_speech_rechecks_the_current_room_before_sending() {
    for (field, value) in [
        ("mode", json!("listen")),
        ("mode", json!("private")),
        ("muted", json!(true)),
        ("speaking_enabled", json!(false)),
        ("speaking", json!(true)),
        ("phase", json!("reconnecting")),
    ] {
        let mut app = live();
        press(&mut app, Item::Speak);
        app.press(Key::Paste("Public draft".into()), SIZE);
        app.press(Key::Enter, SIZE);
        app.press(Key::Down, SIZE);
        let now = refresh_at(&app).unwrap();
        let snapshot = due(&mut app, now).unwrap();
        assert_eq!(snapshot.call.operation, "meeting.snapshot");
        let mut changed = room("listening", 2);
        changed[field] = value;
        reply(&mut app, snapshot, changed);
        app.press(Key::Enter, SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
        assert!(frame(&app).contains("Room changed · speech was not sent"));
        assert_eq!(app.draft.text(), "private code review");
    }
}

#[test]
fn speak_is_separate_cancel_first_exact_and_never_replayed() {
    let mut app = live();
    press(&mut app, Item::Speak);
    let text = "A  short report.\nSecond line 你好";
    app.press(Key::Paste(text.into()), SIZE);
    app.press(Key::Enter, SIZE);
    let review = testing::encode(&view::frame(&app, SIZE), (0, 0, SIZE.0, SIZE.1));
    assert!(
        review.contains("Speak to everyone?")
            && review.contains("▌ Cancel")
            && review.contains("A  short report.")
            && review.contains("Second line 你好"),
        "{review}"
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    app.press(Key::Repeat(Box::new(Key::Enter)), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    let job = take(&mut app, "meeting.speak");
    assert_eq!(
        job.call.request,
        json!({"meeting_id":"meet_1","query":{},"request_id":job.call.request["request_id"],"text":text,"reviewed":true})
    );
    app.meeting.disconnected();
    let read = take(&mut app, "meeting.snapshot");
    reply(&mut app, job, room("left", 5));
    reply(&mut app, read, room("listening", 2));
    assert_eq!(app.meeting.phase(), "listening");
    assert!(app.meeting.speech.text().is_empty());
    assert_eq!(app.draft.text(), "private code review");
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn controls_and_leave_do_not_interrupt_engineering_chat() {
    let mut app = live();
    for (item, action) in [
        (Item::Mute, "mute"),
        (Item::Interrupt, "interrupt"),
        (Item::Enable, "disable-speaking"),
        (Item::Mode, "mode"),
    ] {
        press(&mut app, item);
        let job = take(&mut app, "meeting.control");
        assert_eq!(job.call.request["action"], action);
        if item == Item::Mode {
            assert_eq!(job.call.request["mode"], "active");
        }
        reply(&mut app, job, room("listening", 2));
    }
    press(&mut app, Item::Leave);
    let job = take(&mut app, "meeting.leave");
    reply(&mut app, job, room("left", 3));
    assert_eq!(app.id.as_deref(), Some("ses_room"));
    assert!(frame(&app).contains("Google Meet · left"));
    assert!(matches!(activate(&mut app,Item::Chat),Next::Chat(id) if id=="ses_room"));
    assert!(refresh_at(&app).is_none());
}

#[test]
fn room_notes_and_transcript_render_host_evidence_without_speaker_inference_or_focus_theft() {
    let mut app = live();
    press(&mut app, Item::Notes);
    let job = take(&mut app, "meeting.intelligence");
    let mut notes = json!({"meeting_id":"meet_1","summary":"Sprint review","findings":[{"id":"f","status":"open","text":"Check the rollout"}],"proposals":[{"id":"p","status":"draft","text":"Write the report"}],"segments":[{"id":"a","text":"First\u{1b}[0m","source":"microphone"}]});
    reply(&mut app, job, notes.clone());
    let text = frame(&app);
    assert!(
        text.contains("Sprint review")
            && text.contains("Check the rollout")
            && text.contains("draft · Write the report"),
        "{text}"
    );
    app.press(Key::Escape, SIZE);
    press(&mut app, Item::Transcript);
    let job = take(&mut app, "meeting.intelligence");
    for i in 0..25 {
        notes["segments"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":i.to_string(),"text":format!("Line {i}")}));
    }
    reply(&mut app, job, notes.clone());
    app.press(Key::Home, SIZE);
    let before = frame(&app);
    assert!(
        before.contains("First\\u{1b}[0m") && !before.contains("microphone"),
        "{before}"
    );
    let now = refresh_at(&app).unwrap();
    let job = due(&mut app, now).unwrap();
    assert_eq!(job.call.operation, "meeting.snapshot");
    reply(&mut app, job, room("listening", 2));
    let job = take(&mut app, "meeting.intelligence");
    notes["segments"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"new","text":"Latest"}));
    reply(&mut app, job, notes.clone());
    let after = frame(&app);
    assert_eq!(
        before.lines().position(|l| l.contains("First")),
        after.lines().position(|l| l.contains("First"))
    );
    assert!(!after.contains("Latest"));
    app.press(Key::Down, SIZE);
    app.press(Key::Down, SIZE);
    let anchor = frame(&app)
        .lines()
        .position(|l| l.trim() == "Line 1")
        .unwrap();
    let now = refresh_at(&app).unwrap();
    let job = due(&mut app, now).unwrap();
    reply(&mut app, job, room("listening", 3));
    notes["segments"].as_array_mut().unwrap().remove(0);
    let job = take(&mut app, "meeting.intelligence");
    reply(&mut app, job, notes);
    assert_eq!(
        frame(&app).lines().position(|l| l.trim() == "Line 1"),
        Some(anchor)
    );
    app.press(Key::End, SIZE);
    assert!(frame(&app).contains("Latest"));
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn compact_setup_keyboard_and_pointer_share_selection_and_keep_the_private_draft() {
    let mut app = setup();
    app.apply_settings(crate::settings::Settings::with(json!({"animations":false})));
    let size = (40, 14);
    for _ in 0..7 {
        app.press(Key::Down, size);
    }
    let rendered = view::frame(&app, size);
    let rows = testing::monochrome(&rendered).rows();
    let mode = rows
        .iter()
        .position(|s| s.contains("When addressed"))
        .unwrap();
    assert!(rows[mode].contains('▌'), "{rows:#?}");
    app.press(Key::Click { row: mode, col: 8 }, size);
    app.presentation_time = Some(60_000);
    let changed = testing::monochrome(&view::frame(&app, size)).rows();
    assert!(
        changed[mode].contains("Active") && changed[mode].contains('▌'),
        "{changed:#?}"
    );
    app.press(Key::End, size);
    app.press(Key::Up, size);
    let panel = testing::grid(&view::frame(&app, size)).rows().join("\n");
    assert!(panel.contains("Join Google Meet"), "{panel}");
    app.press(Key::Escape, size);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "private code review");
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn changing_rooms_cannot_transfer_join_settings_or_a_public_draft() {
    let mut app = setup();
    press(&mut app, Item::Mode);
    press(&mut app, Item::Enable);
    press(&mut app, Item::Join);
    let start = take(&mut app, "meeting.start");
    apply(
        &mut app,
        Outcome {
            serial: start.serial,
            result: Err("Another room is open".into()),
        },
    );
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, room("ready", 2));
    assert!(!app.meeting.setup.enable);
    assert_eq!(app.meeting.setup.mode, 0);
    assert!(app.meeting.setup.link.text().is_empty());
    assert!(due(&mut app, Instant::now()).is_none());
    open(&mut app, false);
    let snapshot = take(&mut app, "meeting.snapshot");
    assert_eq!(snapshot.call.request, json!({"query":{}}));
    let mut new = room("listening", 3);
    new["meeting_id"] = json!("meet_2");
    reply(&mut app, snapshot, new);
    press(&mut app, Item::Speak);
    app.press(Key::Paste("Do not send after a disconnect".into()), SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    app.meeting.disconnected();
    let read = take(&mut app, "meeting.snapshot");
    assert_eq!(read.call.request["meeting_id"], "meet_2");
    reply(&mut app, read, room("listening", 4));
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn workspace_returns_to_evidence_and_shows_recorded_sources() {
    let mut app = live();
    press(&mut app, Item::Notes);
    let read = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        read,
        json!({"meeting_id":"meet_1","findings":[{"id":"decision","text":"Ship Friday","status":"confirmed","segment_ids":["turn-3"]}]}),
    );
    assert!(capture(&app, "notes", SIZE).contains("turn-3"));
    app.press(Key::Escape, SIZE);
    assert!(presentation::items(&app.meeting)[app.meeting.selected] == Item::Notes);
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn workspace_restoring_speech_does_not_restore_review_consent() {
    let mut app = live();
    press(&mut app, Item::Speak);
    app.press(Key::Paste("Please repeat that".into()), SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    for (revision, muted) in [(2, true), (3, false)] {
        let now = refresh_at(&app).unwrap();
        let job = due(&mut app, now).unwrap();
        assert_eq!(job.call.operation, "meeting.snapshot");
        let mut current = room("listening", revision);
        current["muted"] = json!(muted);
        reply(&mut app, job, current);
    }
    app.press(Key::Enter, SIZE);
    assert!(
        due(&mut app, Instant::now()).is_none(),
        "Old consent must expire at mute"
    );
    assert!(frame(&app).contains("▌ Cancel"));
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn workspace_finalized_segments_can_be_matched_to_notes() {
    let mut app = live();
    press(&mut app, Item::Transcript);
    let job = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        job,
        json!({"meeting_id":"meet_1", "segments":[{"id":"turn-3", "start_ms":32000, "text":"Ready for review", "source":"remote"}]}),
    );
    let text = capture(&app, "cited-transcript", (40, 14));
    assert!(text.contains("turn-3") && text.contains("0:32") && text.contains("Ready for review"));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn workspace_review_cannot_skip_unseen_pages() {
    let mut app = live();
    press(&mut app, Item::Speak);
    app.press(Key::Paste("report\n".repeat(80)), SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::End, SIZE);
    app.press(Key::Down, SIZE);
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("Review the rest"));
}

#[test]
fn workspace_mode_change_between_speaking_modes_expires_review() {
    let mut app = live();
    press(&mut app, Item::Speak);
    app.press(Key::Paste("Please repeat that".into()), SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    let now = refresh_at(&app).unwrap();
    let job = due(&mut app, now).unwrap();
    assert_eq!(job.call.operation, "meeting.snapshot");
    let mut switched = room("listening", 2);
    switched["mode"] = json!("active");
    reply(&mut app, job, switched);
    assert_eq!(app.meeting.screen, Screen::Speech);
    assert_eq!(app.meeting.selected, 0);
    app.press(Key::Enter, SIZE);
    assert!(
        due(&mut app, Instant::now()).is_none(),
        "Mode change must invalidate armed review consent"
    );
    assert!(frame(&app).contains("▌ Cancel"));
}

#[test]
fn workspace_snapshot_failure_and_room_mismatch_expire_review() {
    let mut app = live();
    press(&mut app, Item::Speak);
    app.press(Key::Paste("Please repeat that".into()), SIZE);
    app.press(Key::Enter, SIZE);
    app.press(Key::Down, SIZE);
    let now = refresh_at(&app).unwrap();
    let job = due(&mut app, now).unwrap();
    assert!(
        apply(
            &mut app,
            Outcome {
                serial: job.serial,
                result: Err("snapshot read timed out".into()),
            },
        )
        .is_none()
    );
    assert_eq!(app.meeting.screen, Screen::Speech);
    assert_eq!(app.meeting.selected, 0);
    let at = refresh_at(&app).unwrap();
    let recover = due(&mut app, at).unwrap();
    reply(&mut app, recover, room("listening", 2));
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("▌ Cancel"));

    app.press(Key::Down, SIZE);
    let at = refresh_at(&app).unwrap();
    let mismatch_job = due(&mut app, at).unwrap();
    let mut changed = room("listening", 3);
    changed["session_id"] = json!("ses_other");
    reply(&mut app, mismatch_job, changed);
    assert_eq!(app.meeting.screen, Screen::Speech);
    assert_eq!(app.meeting.selected, 0);
}

fn location_query() -> Value {
    json!({"location":{"directory":"/repo","workspace":"work"}})
}

#[compio::test]
async fn workspace_reconciles_lost_admission_then_displays_denial_without_replay() {
    compio::time::timeout(Duration::from_secs(10), lost_admission())
        .await
        .unwrap();
}

async fn lost_admission() {
    let mut app = setup();
    press(&mut app, Item::Join);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, room("ready", 1));
    let agent = take(&mut app, "session.switchAgent");
    reply(&mut app, agent, json!({"data":{}}));
    let lost = take(&mut app, "meeting.join");
    let (client, mut peer) = testing::peer().await;
    let (late, (name, body)) = futures_util::join!(lost.perform(&client), async {
        let request = peer.ignore().await;
        client.shutdown().await.unwrap();
        request
    });
    assert!(late.result.is_err());
    assert_eq!(name, "meeting.join");
    assert_eq!(
        body,
        json!({"query":location_query(),"meeting_id":"meet_1","request_id":body["request_id"],"mode":"when-addressed","meet":"https://meet.google.com/abc-defg-hij","speaking_enabled":false})
    );
    app.meeting.disconnected();
    let (client, mut peer) = testing::peer().await;
    let mut denied = room("denied", 3);
    denied["reason"] = json!("Host declined admission");
    for response in [room("waiting", 2), denied] {
        let at = refresh_at(&app).unwrap();
        let read = due(&mut app, at).unwrap();
        let (result, (name, body)) =
            futures_util::join!(read.perform(&client), peer.answer(response));
        assert_eq!(name, "meeting.snapshot");
        assert_eq!(
            body,
            json!({"query":location_query(),"meeting_id":"meet_1"})
        );
        apply(&mut app, result);
        if refresh_at(&app).is_some() {
            assert!(capture(&app, "waiting", SIZE).contains("waiting"));
        }
    }
    apply(&mut app, late);
    assert!(capture(&app, "denial", SIZE).contains("Host declined admission"));
    assert!(due(&mut app, Instant::now() + Duration::from_secs(60)).is_none());
    assert!(!presentation::items(&app.meeting).contains(&Item::Join));
    client.shutdown().await.unwrap();
}

fn capture(app: &App, scene: &str, size: (usize, usize)) -> String {
    let canvas = view::frame(app, size);
    let rows = testing::grid(&canvas).rows().join("\n");
    println!("FRAME {scene} {}x{}\n{rows}\nEND FRAME", size.0, size.1);
    rows
}

#[test]
fn workspace_setup_selects_only_the_private_route() {
    let mut app = setup();
    app.models = vec![
        json!({"providerID":"old","id":"unavailable","enabled":true,"status":"deprecated"}),
        json!({"providerID":"test","id":"engine","profiles":[{"name":"work"}]}),
    ];
    press(&mut app, Item::Engineering);
    let text = capture(&app, "setup", SIZE);
    assert!(text.contains("test/engine · work") && text.contains("openai"));
    assert!(crate::target::model(&app).is_none());
    app.press(Key::Down, SIZE);
    app.press(Key::Down, SIZE);
    let compact = capture(&app, "join", (40, 14));
    assert!(
        compact
            .lines()
            .any(|line| line.contains("Join Google Meet") && line.contains('▌'))
    );
    app.press(Key::Enter, (27, 10));
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Up, SIZE);
    app.press(Key::Enter, SIZE);
    let start = take(&mut app, "meeting.start");
    assert_eq!(
        start.call.request,
        json!({"query":{},"request_id":start.call.request["request_id"],"engineering_model":{"providerID":"test","id":"engine","profile":"work"},"live_provider":"openai"})
    );
}

#[test]
fn workspace_activity_matches_session_and_reader_recovers_after_loss() {
    let mut app = live();
    app.transcript.running = true;
    app.transcript.info =
        json!({"agent":"build","model":{"providerID":"test","id":"private-model"}});
    let at = refresh_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    let mut snapshot = room("listening", 2);
    snapshot["latency_ms"] = json!(83);
    snapshot["dropped_audio_ms"] = json!(12);
    snapshot["live_model"] = json!("audio-model");
    reply(&mut app, read, snapshot);
    press(&mut app, Item::Activity);
    let text = capture(&app, "activity", SIZE);
    for expected in ["Working", "private-model", "audio-model", "83 ms", "12 ms"] {
        assert!(text.contains(expected), "{text}");
    }
    app.id = Some("other".into());
    assert!(!frame(&app).contains("private-model") && !frame(&app).contains("Working"));
    app.id = Some("ses_room".into());
    app.press(Key::Escape, SIZE);
    assert!(presentation::items(&app.meeting)[app.meeting.selected] == Item::Activity);
    press(&mut app, Item::Transcript);
    let read = take(&mut app, "meeting.intelligence");
    apply(
        &mut app,
        Outcome {
            serial: read.serial,
            result: Err("Evidence read failed".into()),
        },
    );
    assert!(capture(&app, "read-error", (40, 14)).contains("Evidence read failed"));
    let at = refresh_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    assert_eq!(read.call.operation, "meeting.snapshot");
    reply(&mut app, read, room("listening", 3));
    let read = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        read,
        json!({"meeting_id":"meet_1","segments":[{"id":"turn-3","text":"Ready for review"}]}),
    );
    let text = capture(&app, "transcript", (40, 14));
    assert!(text.contains("Ready for review") && !text.contains("Evidence read failed"));
    app.press(Key::Escape, SIZE);
    app.sheets.view = crate::sheet::View::Board;
    app.switch("ses_room".into());
    assert!(app.sheets.view == crate::sheet::View::Focus);
    assert!(capture(&app, "private", (110, 50)).contains("private code review"));
}

#[compio::test]
async fn workspace_v5_mute_modes_and_exact_review() {
    compio::time::timeout(Duration::from_secs(10), mute_modes_and_review())
        .await
        .unwrap();
}

async fn mute_modes_and_review() {
    let (client, mut peer) = testing::peer().await;
    let mut app = live();
    let mut ids = std::collections::HashSet::new();
    for (index, (item, action, mode, muted)) in [
        (Item::Mute, "mute", "when-addressed", true),
        (Item::Mode, "mode", "active", true),
        (Item::Mute, "unmute", "active", false),
        (Item::Mode, "mode", "listen", false),
        (Item::Mode, "mode", "private", false),
        (Item::Mode, "mode", "when-addressed", false),
    ]
    .into_iter()
    .enumerate()
    {
        press(&mut app, item);
        let job = take(&mut app, "meeting.control");
        let mut snapshot = room("listening", index as u64 + 2);
        snapshot["mode"] = json!(mode);
        snapshot["muted"] = json!(muted);
        let (outcome, (name, body)) =
            futures_util::join!(job.perform(&client), peer.answer(snapshot));
        assert_eq!(name, "meeting.control");
        assert!(ids.insert(body["request_id"].as_str().unwrap().to_owned()));
        let mut expected = json!({"query":location_query(),"meeting_id":"meet_1","request_id":body["request_id"],"action":action});
        if action == "mode" {
            expected["mode"] = json!(mode);
        }
        assert_eq!(body, expected);
        apply(&mut app, outcome);
        assert!(presentation::items(&app.meeting)[app.meeting.selected] == item);
        if muted || matches!(mode, "listen" | "private") {
            press(&mut app, Item::Speak);
            assert!(app.meeting.screen == Screen::Room);
            assert!(due(&mut app, Instant::now()).is_none());
        }
    }
    press(&mut app, Item::Speak);
    let text = "Ship  Friday.\nApproved for review.";
    let size = (40, 14);
    app.press(Key::Paste(text.into()), size);
    app.press(Key::Enter, size);
    let review = capture(&app, "review", size);
    assert!(
        review.contains("▌ Cancel")
            && review.contains("Ship  Friday.")
            && !review.contains("private code review")
    );
    app.press(Key::Down, size);
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("▌ Cancel"));
    app.press(Key::Down, SIZE);
    app.press(Key::Enter, SIZE);
    let job = take(&mut app, "meeting.speak");
    let (outcome, (name, body)) =
        futures_util::join!(job.perform(&client), peer.answer(room("listening", 8)));
    assert_eq!(name, "meeting.speak");
    assert_eq!(
        body,
        json!({"meeting_id":"meet_1","request_id":body["request_id"],"query":location_query(),"text":text,"reviewed":true})
    );
    apply(&mut app, outcome);
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
    client.shutdown().await.unwrap();
}
