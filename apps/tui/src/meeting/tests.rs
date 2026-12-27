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

fn ready_caps() -> Value {
    json!({
        "enabled": true,
        "configured": true,
        "default_provider": "google",
        "default_profile": "work-google",
        "default_model": "gemini-4-live-translate",
        "default_voice": "Charon",
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "openai",
        "voice_profile": "work-openai",
    })
}

fn frame(app: &App) -> String {
    testing::grid(&view::frame(app, SIZE)).rows().join("\n")
}

fn room(phase: &str, revision: u64) -> Value {
    json!({"meeting_id":"meet_1","session_id":"ses_room","phase":phase,"revision":revision,"live_provider":"google","muted":false,"speaking_enabled":phase == "listening","mode":"when-addressed","speaking":false,"dropped_audio_ms":0})
}

fn idle_room() -> Value {
    json!({"phase":"idle","mode":"when-addressed","muted":false,"speaking_enabled":false,"speaking":false,"dropped_audio_ms":0,"revision":0})
}

fn take(app: &mut App, name: &str) -> Job {
    let job = due(app, Instant::now()).unwrap_or_else(|| panic!("missing {name}"));
    assert_eq!(job.call.operation, name);
    assert_eq!(job.call.scope, Scope::Location(app.location.clone()));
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
    app.capabilities = Capabilities::from_value(ready_caps());
    open(&mut app);
    let job = take(&mut app, "meeting.snapshot");
    reply(&mut app, job, room("listening", 1));
    app
}

fn idle() -> App {
    let mut app = app();
    open(&mut app);
    let job = take(&mut app, "meeting.capabilities");
    reply(&mut app, job, ready_caps());
    let snap = take(&mut app, "meeting.snapshot");
    reply(&mut app, snap, idle_room());
    let list = take(&mut app, "meeting.list");
    reply_list(&mut app, list, json!([]));
    app
}

fn reply_list(app: &mut App, job: Job, list: Value) {
    apply(
        app,
        Outcome {
            serial: job.serial,
            result: Ok(list),
        },
    );
}

fn captured(phase: &str, revision: u64) -> Value {
    let mut snap = room(phase, revision);
    snap["mode"] = json!("listen");
    snap["speaking_enabled"] = json!(false);
    snap.as_object_mut().unwrap().remove("live_provider");
    snap
}

fn offer(phase: &str, state: &str, revision: u64) -> Value {
    let mut value = room(phase, revision);
    value["capture_state"] = json!(state);
    value["source"] = json!("meet-tab");
    value["include_mic"] = json!(false);
    value["speaking_enabled"] = json!(false);
    value
}

#[test]
fn start_requests_local_consent_once_without_a_link_and_preserves_draft() {
    let mut app = idle();
    assert!(due(&mut app, Instant::now()).is_none());
    let text = frame(&app);
    assert!(text.contains("Start recording"), "{text}");
    assert!(text.contains("Google Live · work-google"), "{text}");
    assert!(!text.contains("Join Google Meet"), "{text}");
    press(&mut app, Item::Start);
    let job = take(&mut app, "meeting.start");
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    let id = job.call.request["request_id"].clone();
    assert_eq!(
        job.call.request,
        json!({"request_id":id,"query":{},"capture_source":"meet-tab","include_mic":false})
    );
    assert_eq!(
        reply(&mut app, job, offer("ready", "pending", 2)).as_deref(),
        Some("ses_room")
    );
    assert!(!app.meeting.has_audio());
    assert!(refresh_at(&app).is_some());
    assert!(frame(&app).contains("Waiting for local consent"));
    app.press(Key::Escape, SIZE);
    let text = frame(&app);
    assert!(text.contains("Waiting for local consent"), "{text}");
    assert!(!text.contains("Meeting: live"), "{text}");
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn linkless_start_sends_the_selected_source_and_mic_and_never_replaces_a_ready_room() {
    let mut app = idle();
    press(&mut app, Item::Source);
    press(&mut app, Item::Mic);
    assert!(frame(&app).contains("System audio"));
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    assert_eq!(start.call.request["capture_source"], "system-audio");
    assert_eq!(start.call.request["include_mic"], true);
    assert!(start.call.request.get("meet").is_none());
    let mut denied = offer("ready", "denied", 1);
    denied["source"] = json!("system-audio");
    denied["include_mic"] = json!(true);
    reply(&mut app, start, denied);
    let text = frame(&app);
    assert!(
        text.contains("Permission denied") && text.contains("Retry"),
        "{text}"
    );
    assert!(!presentation::items(&app.meeting).contains(&Item::Start));
    assert!(due(&mut app, Instant::now()).is_none());
    press(&mut app, Item::Pause);
    let retry = take(&mut app, "meeting.control");
    assert_eq!(
        retry.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":retry.call.request["request_id"],"action":"retry"})
    );
    let mut unavailable = offer("ready", "unavailable", 2);
    unavailable["source"] = json!("system-audio");
    unavailable["include_mic"] = json!(true);
    reply(&mut app, retry, unavailable);
    assert!(frame(&app).contains("Source unavailable"));
    press(&mut app, Item::Source);
    let switch = take(&mut app, "meeting.control");
    assert_eq!(
        switch.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":switch.call.request["request_id"],"action":"capture","capture_source":"meet-tab","include_mic":true})
    );
    let mut pending = offer("ready", "pending", 3);
    pending["include_mic"] = json!(true);
    assert!(reply(&mut app, switch, pending).is_none());
    assert_eq!(app.meeting.id(), Some("meet_1"));
    assert_eq!(app.meeting.room["session_id"], "ses_room");
    assert!(!app.meeting.has_audio());
}

#[test]
fn only_fresh_flowing_audio_lights_the_footer_and_switching_requires_new_consent() {
    let mut app = idle();
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, offer("ready", "pending", 1));
    app.meeting.notes = json!({"meeting_id":"meet_1","segments":[{"id":"old","source":"remote","text":"Past words"}]});
    for (index, (state, label)) in [
        ("silent", "No audio detected"),
        ("flowing", "Audio flowing"),
        ("paused", "Paused"),
        ("flowing", "Audio flowing"),
    ]
    .into_iter()
    .enumerate()
    {
        let at = refresh_at(&app).unwrap();
        let read = due(&mut app, at).unwrap();
        assert_eq!(read.call.request["meeting_id"], "meet_1");
        reply(&mut app, read, offer("listening", state, index as u64 + 2));
        assert_eq!(app.meeting.has_audio(), state == "flowing");
        assert!(!presentation::items(&app.meeting).contains(&Item::Join));
        let shown = frame(&app);
        assert!(shown.contains(label), "{shown}");
        app.modal = Modal::None;
        let footer = capture(&app, state, (140, 42));
        assert_eq!(
            footer.contains("Meeting: live"),
            state == "flowing",
            "{footer}"
        );
        app.modal = Modal::Meeting;
    }
    press(&mut app, Item::Mic);
    let switch = take(&mut app, "meeting.control");
    assert_eq!(switch.call.request["action"], "capture");
    assert_eq!(switch.call.request["capture_source"], "meet-tab");
    assert_eq!(switch.call.request["include_mic"], true);
    assert!(!app.meeting.has_audio());
    reply(&mut app, switch, offer("ready", "pending", 6));
    let at = refresh_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    reply(&mut app, read, offer("reconnecting", "lost", 7));
    let shown = frame(&app);
    assert!(
        shown.contains("Source lost") && shown.contains("Retry") && shown.contains("Stop"),
        "{shown}"
    );
    assert!(!app.meeting.has_audio());
    press(&mut app, Item::Leave);
    let stop = take(&mut app, "meeting.leave");
    assert_eq!(stop.call.request["meeting_id"], "meet_1");
    reply(&mut app, stop, room("left", 8));
    assert!(!app.meeting.has_audio());
    assert_eq!(app.meeting.room["session_id"], "ses_room");
    assert_eq!(app.meeting.notes["segments"][0]["text"], "Past words");
    assert!(frame(&app).contains("left"));
}

#[test]
fn a_ready_offer_can_be_superseded_by_one_join_but_not_by_a_stale_grant() {
    for status in ["pending", "denied", "unavailable"] {
        let mut app = idle();
        press(&mut app, Item::Start);
        let start = take(&mut app, "meeting.start");
        reply(&mut app, start, offer("ready", status, 2));
        let at = refresh_at(&app).unwrap();
        let stale = due(&mut app, at).unwrap();
        join_link(&mut app, "abc-defg-hij");
        let join = take(&mut app, "meeting.join");
        assert_eq!(join.call.request["meeting_id"], "meet_1");
        assert_eq!(join.call.request["speaking_enabled"], false);
        assert!(join.call.request.get("capture_source").is_none());
        reply(&mut app, join, room("waiting", 3));
        reply(&mut app, stale, offer("listening", "flowing", 4));
        assert_eq!(app.meeting.phase(), "waiting");
        assert!(!app.meeting.has_audio());
        assert!(due(&mut app, Instant::now()).is_none());
    }
}

#[test]
fn remote_pending_offer_needs_a_deliberate_local_reoffer_on_the_same_participant() {
    let mut app = idle();
    let at = watch_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    let mut pending = offer("ready", "pending", 3);
    pending["source"] = json!("system-audio");
    reply(&mut app, read, pending.clone());
    let rendered = frame(&app);
    assert!(rendered.contains("Share on this computer"), "{rendered}");
    assert!(rendered.contains("System audio"), "{rendered}");
    let at = refresh_at(&app).unwrap();
    let poll = due(&mut app, at).unwrap();
    assert_eq!(poll.call.operation, "meeting.snapshot");
    assert_eq!(poll.call.request["meeting_id"], "meet_1");
    reply(&mut app, poll, pending.clone());
    press(&mut app, Item::Share);
    let share = take(&mut app, "meeting.control");
    assert_eq!(
        share.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":share.call.request["request_id"],"action":"capture","capture_source":"system-audio","include_mic":false})
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(reply(&mut app, share, pending).is_none());
    assert!(!app.meeting.has_audio());
    assert_eq!(app.meeting.room["session_id"], "ses_room");
}

#[test]
fn a_ready_response_without_a_capture_report_is_not_recording_or_an_automatic_retry() {
    let mut app = idle();
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, room("ready", 1));
    let shown = frame(&app);
    assert!(shown.contains("Audio sharing was not confirmed"), "{shown}");
    assert!(!app.meeting.has_audio());
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.meeting.room["session_id"], "ses_room");
}

#[test]
fn ready_participant_starts_sharing_in_place_without_a_second_private_session() {
    let mut app = idle();
    let at = watch_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    reply(&mut app, read, room("ready", 1));
    press(&mut app, Item::Start);
    let share = take(&mut app, "meeting.control");
    assert_eq!(
        share.call.request,
        json!({"query":{},"meeting_id":"meet_1","request_id":share.call.request["request_id"],"action":"capture","capture_source":"meet-tab","include_mic":false})
    );
    assert!(reply(&mut app, share, offer("ready", "pending", 2)).is_none());
    assert_eq!(app.meeting.room["session_id"], "ses_room");
}

#[test]
fn an_agent_capture_with_an_audio_report_keeps_its_own_controls_and_unscoped_watch() {
    let mut app = idle();
    let at = watch_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    let mut pending = captured("ready", 1);
    pending["capture_state"] = json!("pending");
    reply(&mut app, read, pending);
    let rows = presentation::items(&app.meeting);
    for hidden in [Item::Share, Item::Source, Item::Mic, Item::Join] {
        assert!(!rows.contains(&hidden));
    }
    assert!(rows.contains(&Item::Pause) && rows.contains(&Item::Leave));
    let at = refresh_at(&app).unwrap();
    let poll = due(&mut app, at).unwrap();
    assert!(poll.call.request.get("meeting_id").is_none());
    let mut flowing = captured("listening", 2);
    flowing["capture_state"] = json!("flowing");
    reply(&mut app, poll, flowing);
    assert!(app.meeting.has_audio());
    let at = refresh_at(&app).unwrap();
    let poll = due(&mut app, at).unwrap();
    reply(&mut app, poll, idle_room());
    assert!(!app.meeting.has_audio());
    assert!(app.meeting.room["capture_state"].is_null());
    let read = take(&mut app, "meeting.intelligence");
    assert_eq!(read.call.request["meeting_id"], "meet_1");
}

#[test]
fn a_foreign_offer_cannot_confirm_audio_or_redirect_retry() {
    let mut app = idle();
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, offer("ready", "pending", 1));
    let at = refresh_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    let mut foreign = offer("listening", "flowing", 2);
    foreign["meeting_id"] = json!("other");
    reply(&mut app, read, foreign);
    assert!(!app.meeting.has_audio());
    let at = refresh_at(&app).unwrap();
    let read = due(&mut app, at).unwrap();
    assert_eq!(read.call.request["meeting_id"], "meet_1");
    reply(&mut app, read, offer("ready", "denied", 3));
    assert!(frame(&app).contains("Permission denied"));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn ready_room_opens_read_only_and_polls_until_denied() {
    let mut app = app();
    app.capabilities = Capabilities::from_value(ready_caps());
    open(&mut app);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, room("waiting", 1));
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
            && text.contains("Start recording"),
        "{text}"
    );
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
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
    assert!(text.contains("Sprint review"), "{text}");
    app.press(Key::Right, SIZE);
    let text = frame(&app);
    assert!(
        text.contains("Check the rollout") && text.contains("draft · Write the report"),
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
        before.contains("First\\u{1b}[0m")
            && before.contains("You / microphone · a")
            && !before.contains("Speaker"),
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
fn changing_rooms_cannot_transfer_a_public_draft() {
    let mut app = idle();
    press(&mut app, Item::Start);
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
    assert!(due(&mut app, Instant::now()).is_none());
    open(&mut app);
    let snapshot = take(&mut app, "meeting.snapshot");
    assert_eq!(
        snapshot.call.request,
        json!({"include_transcript_channels":true,"query":{}})
    );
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
    app.press(Key::Right, SIZE);
    assert!(capture(&app, "actions", SIZE).contains("turn-3"));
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
async fn workspace_reconciles_lost_start_then_displays_denial_without_replay() {
    compio::time::timeout(Duration::from_secs(10), lost_start())
        .await
        .unwrap();
}

async fn lost_start() {
    let mut app = idle();
    press(&mut app, Item::Start);
    let lost = take(&mut app, "meeting.start");
    let (client, mut peer) = testing::peer().await;
    let (late, (name, body)) = futures_util::join!(lost.perform(&client), async {
        let request = peer.ignore().await;
        client.shutdown().await.unwrap();
        request
    });
    assert!(late.result.is_err());
    assert_eq!(name, "meeting.start");
    assert_eq!(
        body,
        json!({"query":location_query(),"request_id":body["request_id"],"capture_source":"meet-tab","include_mic":false})
    );
    app.meeting.disconnected();
    let (client, mut peer) = testing::peer().await;
    let mut denied = room("denied", 3);
    denied["reason"] = json!("Host declined admission");
    for (index, response) in [room("waiting", 2), denied].into_iter().enumerate() {
        let at = refresh_at(&app).unwrap();
        let read = due(&mut app, at).unwrap();
        let (result, (name, body)) =
            futures_util::join!(read.perform(&client), peer.answer(response));
        assert_eq!(name, "meeting.snapshot");
        let mut expected = json!({
            "include_transcript_channels": true,
            "query": location_query(),
        });
        if index > 0 {
            expected["meeting_id"] = json!("meet_1");
        }
        assert_eq!(body, expected);
        apply(&mut app, result);
        if refresh_at(&app).is_some() {
            assert!(capture(&app, "waiting", SIZE).contains("waiting"));
        }
    }
    apply(&mut app, late);
    assert!(capture(&app, "denial", SIZE).contains("Host declined admission"));
    let read = due(&mut app, Instant::now() + Duration::from_secs(60)).unwrap();
    assert_eq!(read.call.operation, "meeting.snapshot");
    assert!(read.call.request.get("meeting_id").is_none());
    client.shutdown().await.unwrap();
}

fn capture(app: &App, scene: &str, size: (usize, usize)) -> String {
    let canvas = view::frame(app, size);
    let rows = testing::grid(&canvas).rows().join("\n");
    println!("FRAME {scene} {}x{}\n{rows}\nEND FRAME", size.0, size.1);
    rows
}

#[test]
fn workspace_setup_refuses_small_terminal_and_starts_with_selected_model() {
    let mut app = idle();
    app.models = vec![
        json!({"providerID":"old","id":"unavailable","enabled":true,"status":"deprecated"}),
        json!({"providerID":"test","id":"engine","profiles":[{"name":"work"}]}),
    ];
    let text = capture(&app, "setup", SIZE);
    assert!(text.contains("Start recording"), "{text}");
    let compact = capture(&app, "start-compact", (40, 14));
    assert!(
        compact
            .lines()
            .any(|line| line.contains("Start recording") && line.contains('▌'))
    );
    app.press(Key::Enter, (27, 10));
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    let start = take(&mut app, "meeting.start");
    assert_eq!(
        start.call.request,
        json!({"query":{},"request_id":start.call.request["request_id"],"capture_source":"meet-tab","include_mic":false})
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

#[test]
fn disabled_meeting_renders_setup_issue_and_refuses_start() {
    let mut app = app();
    let issue = "Meeting capture is off. Set meeting.enable to true and meeting.google.profile to an API-key profile in ycoding.json.";
    app.capabilities = Capabilities::from_value(json!({
        "enabled": false,
        "configured": false,
        "default_provider": "google",
        "setup_issue": issue,
        "voice_enabled": false,
        "voice_configured": false,
        "voice_provider": "openai",
    }));
    open(&mut app);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    let rendered = frame(&app);
    assert!(
        rendered.contains("Start recording [disabled]"),
        "{rendered}"
    );
    assert!(rendered.contains("Meeting capture is off."), "{rendered}");
    assert!(!rendered.contains("Voice: disabled"), "{rendered}");
    assert!(!rendered.contains("Meeting: disabled"), "{rendered}");
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(frame(&app).contains("Meeting capture is off."));
}

#[test]
fn missing_profile_and_ready_footer_badges_are_omitted() {
    let mut app = app();
    let issue = "meeting.google.profile is not set. Add a Google API-key profile in Integrations, then set meeting.google.profile in ycoding.json.";
    app.capabilities = Capabilities::from_value(json!({
        "enabled": true,
        "configured": false,
        "default_provider": "google",
        "setup_issue": issue,
        "voice_enabled": true,
        "voice_configured": false,
        "voice_provider": "openai",
        "voice_setup_issue": "voice.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set voice.openai.profile in ycoding.json.",
    }));
    let footer = testing::grid(&view::frame(&app, (110, 50)))
        .rows()
        .join("\n");
    assert!(!footer.contains("Voice: disabled"), "{footer}");
    assert!(!footer.contains("Meeting: disabled"), "{footer}");
    open(&mut app);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    let rendered = frame(&app);
    assert!(
        rendered.contains("Start recording [disabled]"),
        "{rendered}"
    );
    assert!(rendered.contains("Google Live profile unset"), "{rendered}");
    assert!(
        rendered.contains("meeting.google.profile is not set."),
        "{rendered}"
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());

    app.modal = Modal::None;
    app.capabilities = Capabilities::from_value(ready_caps());
    let ready_footer = testing::grid(&view::frame(&app, (110, 50)))
        .rows()
        .join("\n");
    assert!(
        !ready_footer.contains("Voice: openai/work-openai"),
        "{ready_footer}"
    );
    assert!(
        !ready_footer.contains("Meeting: google/work-google"),
        "{ready_footer}"
    );
}

#[test]
fn disabled_meeting_renders_full_setup_issue_once_without_duplicate_notice() {
    let mut app = app();
    let issue = "meeting.google.profile is not set. Add a Google API-key profile in Integrations, then set meeting.google.profile in ycoding.json.";
    app.capabilities = Capabilities::from_value(json!({
        "enabled": true,
        "configured": false,
        "default_provider": "google",
        "setup_issue": issue,
        "voice_enabled": false,
        "voice_configured": false,
        "voice_provider": "openai",
    }));
    open(&mut app);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    let rendered = frame(&app);
    assert_eq!(
        rendered
            .matches("meeting.google.profile is not set.")
            .count(),
        1,
        "expected setup_issue rendered once without truncated duplicate:\n{rendered}"
    );
    let unwrapped = rendered.split_whitespace().collect::<String>();
    let target = issue.split_whitespace().collect::<String>();
    assert!(
        unwrapped.contains(&target),
        "expected full setup_issue:\n{rendered}"
    );
    assert!(
        rendered.contains("Set meeting.enable and meeting.google.profile in ycoding.json"),
        "expected concrete provider in help line:\n{rendered}"
    );
}

#[test]
fn capabilities_fallback_issue_names_provider_and_rpc_error_disables_start() {
    let google = Capabilities::from_value(json!({
        "enabled": true,
        "configured": false,
        "default_provider": "google",
        "voice_enabled": true,
        "voice_configured": false,
        "voice_provider": "google",
    }));
    assert!(
        google
            .meeting_issue()
            .contains("Add a Google API-key profile")
    );
    assert!(
        google
            .voice_issue()
            .contains("Add a Google API-key profile")
    );
    let openai = Capabilities::from_value(json!({
        "enabled": true,
        "configured": false,
        "default_provider": "openai",
        "voice_enabled": true,
        "voice_configured": false,
        "voice_provider": "openai",
    }));
    assert!(
        openai
            .meeting_issue()
            .contains("Add an OpenAI API-key profile")
    );
    assert!(
        openai
            .voice_issue()
            .contains("Add an OpenAI API-key profile")
    );

    let mut failed = app();
    failed.capabilities.record_error("runtime unavailable");
    assert!(!failed.capabilities.meeting_ready());
    assert!(!failed.capabilities.voice_ready());
    assert_eq!(failed.capabilities.meeting_issue(), "runtime unavailable");
    assert_eq!(failed.capabilities.voice_issue(), "runtime unavailable");
    open(&mut failed);
    let job = take(&mut failed, "meeting.capabilities");
    apply(
        &mut failed,
        Outcome {
            serial: job.serial,
            result: Err("meeting.capabilities failed".into()),
        },
    );
    let rendered = frame(&failed);
    assert!(
        rendered.contains("Start recording [disabled]"),
        "{rendered}"
    );
    failed.press(Key::Enter, SIZE);
    let retry = take(&mut failed, "meeting.capabilities");
    assert_eq!(retry.call.operation, "meeting.capabilities");
}

#[test]
fn voice_routes_validate_redact_and_select_without_exposing_tokens() {
    let valid_token = "a".repeat(64);
    let revision = "c".repeat(64);
    let leaked_label = format!("Studio {}", "d".repeat(64));
    let caps = Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "google",
        "voice_profile": "legacy-profile",
        "voice_routes": {
            "revision": revision,
            "choices": [
                {"provider": "google", "label": "Studio", "model": "gemini-4-live", "token": valid_token, "selected": true},
                {"provider": "other", "label": "Unknown", "model": "other", "token": "b".repeat(64), "selected": false},
                {"provider": "google", "label": "Corrupt", "model": "live", "token": "z".repeat(64), "selected": false},
                {"provider": "google", "label": leaked_label, "model": "live", "token": "d".repeat(64), "selected": false}
            ]
        }
    }));
    let debug = format!("{caps:?}");
    assert!(!debug.contains(&valid_token));
    assert!(!debug.contains(&revision));
    assert!(caps.voice_ready());
    assert!(caps.voice_profile.is_none());
    let routes = caps.voice_routes.as_ref().unwrap();
    assert_eq!(routes.choices.len(), 1);
    assert_eq!(
        caps.selected_voice_route().map(|r| r.token.as_str()),
        Some(valid_token.as_str())
    );
    assert_eq!(caps.voice_route_provider(), Some(Provider::GeminiLive));
    assert_eq!(caps.voice_short(), "Google Live · Studio");
    assert!(!caps.voice_short().contains(&valid_token));

    let empty = Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "openai",
        "voice_routes": {
            "choices": [
                {"provider": "openai", "label": "Bad", "model": "live", "token": "INVALID", "selected": true}
            ]
        }
    }));
    assert!(!empty.voice_ready());
    assert!(empty.selected_voice_route().is_none());
}

#[test]
fn contract_opt_in_gates_meeting_reads_and_never_writes() {
    let mut caps_body = json!({"include_voice_routes": true, "query": {}});
    sanitize_request("meeting.capabilities", &mut caps_body, false);
    assert_eq!(caps_body, json!({"query": {}}));

    let mut caps_match = json!({"query": {}});
    sanitize_request("meeting.capabilities", &mut caps_match, true);
    assert_eq!(
        caps_match,
        json!({"include_voice_routes": true, "query": {}})
    );

    for op in ["meeting.snapshot", "meeting.intelligence"] {
        let mut body =
            json!({"meeting_id": "meet_1", "include_transcript_channels": true, "query": {}});
        sanitize_request(op, &mut body, false);
        assert_eq!(body, json!({"meeting_id": "meet_1", "query": {}}));

        let mut matched = json!({"meeting_id": "meet_1", "query": {}});
        sanitize_request(op, &mut matched, true);
        assert_eq!(
            matched,
            json!({"meeting_id": "meet_1", "include_transcript_channels": true, "query": {}})
        );
    }

    for write_op in [
        "meeting.start",
        "meeting.control",
        "meeting.speak",
        "meeting.leave",
    ] {
        let mut body = json!({
            "request_id": "req_1",
            "include_voice_routes": true,
            "include_transcript_channels": true,
            "query": {}
        });
        sanitize_request(write_op, &mut body, true);
        assert_eq!(body, json!({"request_id": "req_1", "query": {}}));
    }

    let mut app = app();
    open(&mut app);
    let caps_job = take(&mut app, "meeting.capabilities");
    assert_eq!(caps_job.call.request["include_voice_routes"], json!(true));
    assert!(
        caps_job
            .call
            .request
            .get("include_transcript_channels")
            .is_none()
    );
    reply(&mut app, caps_job, ready_caps());

    let snap_job = take(&mut app, "meeting.snapshot");
    assert_eq!(
        snap_job.call.request["include_transcript_channels"],
        json!(true)
    );
    assert!(snap_job.call.request.get("include_voice_routes").is_none());
    reply(&mut app, snap_job, room("listening", 1));

    press(&mut app, Item::Transcript);
    let intel_job = take(&mut app, "meeting.intelligence");
    assert_eq!(
        intel_job.call.request["include_transcript_channels"],
        json!(true)
    );
}

#[test]
fn transcript_channels_retain_provenance_only_for_same_segment_and_source() {
    let mut app = live();
    press(&mut app, Item::Transcript);
    let first = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        first,
        json!({
            "meeting_id": "meet_1",
            "segments": [{
                "id": "s1",
                "source": "remote",
                "text": "Launch on Monday",
                "original_text": "Launch on Monday",
                "translated_text": "เปิดตัววันจันทร์",
                "target_language": "th",
                "provider": "google",
                "model": "paired"
            }],
            "findings": [],
            "proposals": []
        }),
    );

    let now = refresh_at(&app).unwrap();
    let snap = due(&mut app, now).unwrap();
    assert_eq!(snap.call.operation, "meeting.snapshot");
    reply(&mut app, snap, room("listening", 2));
    let same = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        same,
        json!({
            "meeting_id": "meet_1",
            "segments": [
                {"id": "s1", "source": "remote", "text": "Launch on Monday"},
                {"id": "s1", "source": "microphone", "text": "Launch on Monday"},
                {"id": "s2", "source": "remote", "text": "Launch on Monday"}
            ],
            "findings": [],
            "proposals": []
        }),
    );
    let segs = app.meeting.notes["segments"].as_array().unwrap();
    assert_eq!(segs[0]["translated_text"], "เปิดตัววันจันทร์");
    assert_eq!(segs[0]["target_language"], "th");
    assert_eq!(segs[0]["provider"], "google");
    assert_eq!(segs[0]["model"], "paired");
    assert!(segs[1].get("translated_text").is_none());
    assert!(segs[2].get("translated_text").is_none());
}

#[test]
fn live_partial_and_audio_ignore_paused_disconnected_and_finalized_segments() {
    let mut app = live();
    app.meeting.room["partial_transcript"] = json!("Draft speech");
    app.meeting.room["partial_segment_id"] = json!("s1");
    assert_eq!(app.meeting.live_partial(), Some("Draft speech"));
    assert!(app.meeting.has_audio());

    app.meeting.notes = json!({
        "meeting_id": "meet_1",
        "segments": [{"id": "s1", "source": "remote", "text": "Final speech"}],
        "findings": [],
        "proposals": []
    });
    assert_eq!(app.meeting.live_partial(), None);
    assert!(app.meeting.has_audio());

    app.meeting.notes["segments"] = json!([
        {"id": "s1", "source": "remote", "text": "Final speech"},
        {"id": "g1", "source": "gap", "text": "Connection lost"}
    ]);
    assert!(!app.meeting.has_audio());

    app.meeting.room["partial_segment_id"] = json!("s2");
    app.meeting.room["reason"] = json!("Paused");
    assert_eq!(app.meeting.live_partial(), None);
    assert!(!app.meeting.has_audio());
    assert!(!app.meeting.can_speak());

    app.meeting.room["reason"] = json!("Track lost");
    assert_eq!(app.meeting.live_partial(), None);
    assert!(!app.meeting.has_audio());
    assert!(!app.meeting.can_speak());
}

#[test]
fn transcript_renders_channels_and_capture_metadata_without_leaking_tokens() {
    let mut app = live();
    app.meeting.room["source"] = json!("meet-tab");
    app.meeting.room["include_mic"] = json!(false);
    app.meeting.room["partial_transcript"] = json!("Still talking");
    app.meeting.room["partial_segment_id"] = json!("s2");
    press(&mut app, Item::Transcript);
    let intel = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        intel,
        json!({
            "meeting_id": "meet_1",
            "segments": [{
                "id": "s1",
                "source": "remote",
                "text": "Launch on Monday",
                "original_text": "Launch on Monday",
                "translated_text": "เปิดตัววันจันทร์",
                "target_language": "th",
                "provider": "google",
                "model": "paired"
            }],
            "findings": [],
            "proposals": []
        }),
    );
    let transcript = frame(&app);
    assert!(transcript.contains("Remote / Meet tab"), "{transcript}");
    assert!(transcript.contains("Launch on Monday"), "{transcript}");
    assert!(transcript.contains("เปิดตัววันจันทร์"), "{transcript}");
    assert!(transcript.contains("Still talking"), "{transcript}");

    app.press(Key::Escape, SIZE);
    press(&mut app, Item::Activity);
    let activity = frame(&app);
    assert!(activity.contains("Meet tab · Mic off"), "{activity}");
}

#[test]
fn selected_voice_route_fails_closed_when_none_selected_or_token_stale() {
    let first_token = "1".repeat(64);
    let second_token = "2".repeat(64);
    let stale_token = "9".repeat(64);
    let none_selected = Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "openai",
        "voice_routes": {
            "choices": [
                {"provider": "openai", "label": "Primary", "model": "gpt-live-1.1", "token": first_token, "selected": false},
                {"provider": "google", "label": "Backup", "model": "gemini-4-live", "token": second_token, "selected": false}
            ]
        }
    }));
    assert!(none_selected.selected_voice_route().is_none());
    assert!(none_selected.voice_route_provider().is_none());
    assert!(!none_selected.voice_ready());

    let explicit = Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "openai",
        "voice_routes": {
            "choices": [
                {"provider": "openai", "label": "Primary", "model": "gpt-live-1.1", "token": first_token, "selected": true},
                {"provider": "google", "label": "Backup", "model": "gemini-4-live", "token": second_token, "selected": false}
            ]
        }
    }));
    assert!(explicit.voice_ready());
    assert_eq!(
        explicit
            .selected_voice_route_by_token(&second_token)
            .map(|r| r.label.as_str()),
        Some("Backup")
    );
    assert!(
        explicit
            .selected_voice_route_by_token(&stale_token)
            .is_none()
    );
    assert_eq!(explicit.voice_route_choices().len(), 2);
}

#[test]
fn transcript_channel_switching_filters_original_translated_and_both() {
    let mut app = live();
    press(&mut app, Item::Transcript);
    let intel = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        intel,
        json!({
            "meeting_id": "meet_1",
            "segments": [{
                "id": "s1",
                "source": "remote",
                "text": "Launch on Monday",
                "original_text": "Launch on Monday",
                "translated_text": "เปิดตัววันจันทร์",
                "target_language": "th",
                "provider": "google",
                "model": "paired"
            }],
            "findings": [],
            "proposals": []
        }),
    );

    let both = frame(&app);
    assert!(both.contains("Both"), "{both}");
    assert!(both.contains("Original · Launch on Monday"), "{both}");
    assert!(both.contains("Translated · เปิดตัววันจันทร์"), "{both}");

    app.press(Key::Char('c'), SIZE);
    let original = frame(&app);
    assert!(original.contains("Original"), "{original}");
    assert!(original.contains("Launch on Monday"), "{original}");
    assert!(!original.contains("เปิดตัววันจันทร์"), "{original}");

    app.press(Key::Tab, SIZE);
    let translated = frame(&app);
    assert!(translated.contains("Translated"), "{translated}");
    assert!(!translated.contains("Launch on Monday"), "{translated}");
    assert!(translated.contains("เปิดตัววันจันทร์"), "{translated}");

    app.press(Key::Char('c'), SIZE);
    let wrapped = frame(&app);
    assert!(wrapped.contains("Original · Launch on Monday"), "{wrapped}");
    assert!(wrapped.contains("Translated · เปิดตัววันจันทร์"), "{wrapped}");
}

fn settings(meeting: Value) -> crate::settings::Settings {
    crate::settings::Settings::with(json!({"meeting": meeting}))
}

fn join_link(app: &mut App, link: &str) {
    press(app, Item::Join);
    app.meeting.link.clear();
    app.press(Key::Paste(link.into()), SIZE);
    app.press(Key::Enter, SIZE);
}

#[test]
fn joining_a_link_starts_once_sends_saved_source_and_mic_and_retries_the_same_meeting() {
    for size in [(80, 24), (140, 42)] {
        let mut app = idle();
        app.apply_settings(settings(
            json!({"source":"system-audio","include_mic":true}),
        ));
        join_link(&mut app, "not a link");
        assert!(due(&mut app, Instant::now()).is_none());
        let text = testing::grid(&view::frame(&app, size)).rows().join("\n");
        assert!(text.contains("Expected a Google Meet code"), "{text}");
        app.press(Key::Escape, SIZE);
        join_link(&mut app, "abc-defg-hij");
        let start = take(&mut app, "meeting.start");
        assert!(start.call.request.get("capture_source").is_none());
        assert!(start.call.request.get("include_mic").is_none());
        reply(&mut app, start, room("ready", 1));
        let join = take(&mut app, "meeting.join");
        let first = join.call.request["request_id"].clone();
        assert_eq!(join.call.request["meeting_id"], "meet_1");
        assert_eq!(
            join.call.request["meet"],
            "https://meet.google.com/abc-defg-hij"
        );
        assert_eq!(join.call.request["source"], "system-audio");
        assert_eq!(join.call.request["include_mic"], true);
        apply(
            &mut app,
            Outcome {
                serial: join.serial,
                result: Err("meeting.join refused: host is away".into()),
            },
        );
        let snapshot = take(&mut app, "meeting.snapshot");
        reply(&mut app, snapshot, room("ready", 1));
        let text = testing::grid(&view::frame(&app, size)).rows().join("\n");
        assert!(text.contains("host is away"), "{text}");
        let label = chat_label(&app).unwrap();
        assert!(label.contains("host is away"), "{label}");
        press(&mut app, Item::Join);
        app.press(Key::Enter, SIZE);
        let retry = take(&mut app, "meeting.join");
        assert_eq!(retry.call.request["meeting_id"], "meet_1");
        assert_eq!(retry.call.request["source"], "system-audio");
        assert_ne!(retry.call.request["request_id"], first);
    }
}

#[test]
fn saved_transcript_language_changes_the_visible_transcript() {
    let shown = |preference: Value| {
        let mut app = live();
        app.apply_settings(settings(preference));
        press(&mut app, Item::Transcript);
        let job = take(&mut app, "meeting.intelligence");
        reply(
            &mut app,
            job,
            json!({"meeting_id":"meet_1","segments":[{"id":"seg_1","source":"remote","text":"Launch on Monday","original_text":"Launch on Monday","translated_text":"เปิดตัววันจันทร์","target_language":"th"}],"findings":[],"proposals":[]}),
        );
        frame(&app)
    };
    let recorded = shown(json!({}));
    assert!(recorded.contains("Launch on Monday"), "{recorded}");
    assert!(recorded.contains("Translated ·"), "{recorded}");
    let english = shown(json!({"language":"en"}));
    assert!(english.contains("Launch on Monday"), "{english}");
    assert!(!english.contains("Translated ·"), "{english}");
    let thai = shown(json!({"language":"th"}));
    assert!(!thai.contains("Launch on Monday"), "{thai}");
}

#[test]
fn an_ended_meeting_without_speech_says_so_and_keeps_its_notes() {
    let mut app = live();
    app.meeting.room = room("left", 2);
    app.meeting.notes = json!({"meeting_id":"meet_1","summary":"Notes kept","segments":[]});
    app.meeting.screen = Screen::Notes;
    let shown = frame(&app);
    assert!(shown.contains("No speech detected"), "{shown}");
    assert!(shown.contains("Notes kept"), "{shown}");
    app.meeting.notes["segments"] = json!([{"id":"a","text":"Hello","source":"microphone"}]);
    assert!(!frame(&app).contains("No speech detected"));
}

#[test]
fn a_wide_silent_meeting_says_so_once_without_splitting_words() {
    let mut app = live();
    app.meeting.room = room("left", 2);
    app.meeting.notes = json!({"meeting_id":"meet_1","segments":[],"findings":[],"proposals":[]});
    app.meeting.screen = Screen::Transcript;
    let shown = testing::grid(&view::frame(&app, (140, 42)))
        .rows()
        .join("\n");
    assert!(shown.contains("LIVE NOTES"), "{shown}");
    assert_eq!(shown.matches("No speech detected").count(), 1, "{shown}");
    for word in ["transcript", "created", "defaults"] {
        assert!(shown.contains(word), "{word}\n{shown}");
    }
}

#[test]
fn a_silent_meeting_offers_a_new_meeting_and_its_audio_sources() {
    let mut app = live();
    app.meeting.room = room("left", 2);
    app.meeting.notes = json!({"meeting_id":"meet_1","segments":[],"findings":[],"proposals":[]});
    app.meeting.screen = Screen::Transcript;
    let shown = frame(&app);
    for offered in ["n new", "a audio"] {
        assert!(shown.contains(offered), "{offered}\n{shown}");
    }
    app.react(Key::Char('n'), (140, 42));
    assert!(matches!(app.meeting.screen, Screen::Room));
    app.meeting.screen = Screen::Transcript;
    app.react(Key::Char('a'), (140, 42));
    let shown = frame(&app);
    assert!(shown.contains("Meeting defaults"), "{shown}");
}

#[test]
fn a_wide_transcript_shows_the_live_notes_beside_it() {
    let mut app = live();
    app.meeting.screen = Screen::Transcript;
    app.meeting.notes = json!({
        "meeting_id": "meet_1",
        "summary": "Wait for the crash report",
        "segments": [{"id": "s1", "source": "remote", "text": "The Mac build passed"}],
        "findings": [],
        "proposals": []
    });
    let wide = crate::testing::grid(&crate::view::frame(&app, (140, 42)))
        .rows()
        .join("\n");
    assert!(wide.contains("The Mac build passed"), "{wide}");
    assert!(
        wide.contains("LIVE NOTES") && wide.contains("Wait for the crash report"),
        "{wide}"
    );
    let narrow = crate::testing::grid(&crate::view::frame(&app, (60, 30)))
        .rows()
        .join("\n");
    assert!(
        narrow.contains("The Mac build passed") && !narrow.contains("LIVE NOTES"),
        "{narrow}"
    );
}

#[test]
fn an_idle_meeting_names_its_source_and_offers_past_meetings() {
    let mut app = idle();
    let shown = frame(&app);
    for expected in [
        "New meeting",
        "Meet tab",
        "Mic off",
        "Add Meet link",
        "Search",
        "Recent meetings",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }
    press(&mut app, Item::Recent);
    assert!(frame(&app).contains("Meeting recaps"));
}

#[test]
fn pause_and_the_microphone_choice_act_from_the_meeting_page() {
    let mut app = live();
    press(&mut app, Item::Pause);
    let job = take(&mut app, "meeting.control");
    assert_eq!(job.call.request["action"], "pause");
    let mut app = idle();
    press(&mut app, Item::Mic);
    assert!(frame(&app).contains("Mic on"));
}

#[test]
fn the_meeting_chat_shows_why_a_join_failed() {
    let mut app = live();
    let mut failed = room("failed", 2);
    failed["reason"] = json!("The host did not admit the participant");
    app.meeting.request(&app.location, Op::Snapshot, json!({}));
    let job = take(&mut app, "meeting.snapshot");
    reply(&mut app, job, failed);
    let label = chat_label(&app).unwrap();
    assert!(
        label.contains("failed · The host did not admit the participant"),
        "{label}"
    );
    app.meeting.feedback = Some("Meeting workers are busy".into());
    let label = chat_label(&app).unwrap();
    assert!(label.contains("Meeting workers are busy"), "{label}");
}

#[test]
fn an_open_meetings_screen_finds_a_meeting_started_elsewhere_and_drops_a_gone_one() {
    let mut app = idle();
    assert!(due(&mut app, Instant::now()).is_none());
    let at = watch_at(&app).expect("an idle meetings screen reads again");
    let job = due(&mut app, at).unwrap();
    assert_eq!(job.call.operation, "meeting.snapshot");
    reply(&mut app, job, room("listening", 1));
    assert_eq!(app.meeting.phase(), "listening");
    assert!(watch_at(&app).is_none());
    let at = refresh_at(&app).unwrap();
    let job = due(&mut app, at).unwrap();
    reply(&mut app, job, room("left", 2));
    let at = watch_at(&app).expect("a finished meeting is read again");
    let job = due(&mut app, at).unwrap();
    reply(&mut app, job, idle_room());
    assert_eq!(app.meeting.phase(), "idle");
}

#[test]
fn a_meeting_the_agent_started_keeps_its_recap_after_it_is_stopped_elsewhere() {
    let mut app = idle();
    let at = watch_at(&app).unwrap();
    let job = due(&mut app, at).unwrap();
    let capture = captured("listening", 1);
    reply(&mut app, job, capture);
    let items = presentation::items(&app.meeting);
    assert!(items.contains(&Item::Pause));
    assert!(items.contains(&Item::Leave));
    assert!(items.contains(&Item::Transcript));
    for hidden in [
        Item::Mode,
        Item::Enable,
        Item::Mute,
        Item::Interrupt,
        Item::Speak,
        Item::Join,
    ] {
        assert!(!items.contains(&hidden));
    }
    let at = refresh_at(&app).unwrap();
    let job = due(&mut app, at).unwrap();
    assert_eq!(job.call.operation, "meeting.snapshot");
    assert!(job.call.request.get("meeting_id").is_none());
    reply(&mut app, job, idle_room());
    assert_eq!(app.meeting.phase(), "left");
    let recap = take(&mut app, "meeting.intelligence");
    assert_eq!(recap.call.request["meeting_id"], "meet_1");
    reply(
        &mut app,
        recap,
        json!({"meeting_id":"meet_1", "summary":"Shipped on Friday"}),
    );
    assert!(frame(&app).contains("Shipped on Friday"));
}

#[test]
fn a_meeting_the_agent_started_whose_source_was_lost_is_retried() {
    let mut app = idle();
    let at = watch_at(&app).unwrap();
    let job = due(&mut app, at).unwrap();
    let capture = captured("reconnecting", 1);
    reply(&mut app, job, capture);
    assert!(frame(&app).contains("Retry"));
    press(&mut app, Item::Pause);
    let job = take(&mut app, "meeting.control");
    assert_eq!(job.call.request["action"], "retry");
    assert_eq!(job.call.request["meeting_id"], "meet_1");
    reply(&mut app, job, captured("ready", 2));
    assert!(frame(&app).contains("Press Start on the capture page"));
    press(&mut app, Item::Pause);
    let job = take(&mut app, "meeting.control");
    assert_eq!(job.call.request["action"], "pause");
    let mut paused = captured("ready", 3);
    paused["reason"] = json!("Paused");
    paused["muted"] = json!(true);
    reply(&mut app, job, paused);
    assert!(frame(&app).contains("Resume"));
    press(&mut app, Item::Pause);
    let job = take(&mut app, "meeting.control");
    assert_eq!(job.call.request["action"], "resume");
}

#[test]
fn meeting_home_moves_only_when_enabled_and_search_opens_the_selected_recap() {
    let mut app = idle();
    let size = (140, 42);
    app.presentation_time = Some(0);
    let shown = capture(&app, "home", size);
    for label in [
        "New meeting",
        "Meet tab",
        "Mic off",
        "Add Meet link",
        "Start recording",
        "Recent meetings",
        "Search",
    ] {
        assert!(shown.contains(label), "{label}: {shown}");
    }
    assert!(
        shown
            .chars()
            .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
    );
    app.presentation_time = Some(1000);
    assert_ne!(shown, capture(&app, "moving", size));
    app.settings.update(&["animations"], json!(false)).unwrap();
    let still = capture(&app, "still", size);
    app.presentation_time = Some(2000);
    assert_eq!(still, capture(&app, "still", size));
    app.press(Key::Char('/'), size);
    app.press(Key::Paste("Design".into()), size);
    app.press(Key::Enter, size);
    let job = take(&mut app, "meeting.list");
    assert_eq!(job.call.request["search"], "Design");
    reply_list(
        &mut app,
        job,
        json!([{"meeting_id":"recap_7", "title":"Design handoff", "created_at":"2026-12-16T09:00:00Z", "elapsed_ms":1574000}]),
    );
    let shown = capture(&app, "search", size);
    for text in ["Design handoff", "2026-12-16", "26:14"] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    app.press(Key::Enter, size);
    let job = take(&mut app, "meeting.intelligence");
    assert_eq!(job.call.request["meeting_id"], "recap_7");
    reply(
        &mut app,
        job,
        json!({"meeting_id":"recap_7", "summary":"Friday review"}),
    );
    assert!(frame(&app).contains("Friday review"));
    app.press(Key::Escape, size);
    assert!(frame(&app).contains("Design handoff"));
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn activity_waits_for_real_speech_in_both_meeting_types_and_paused_audio_stays_quiet() {
    for snapshot in [room, captured] {
        let mut app = live();
        app.meeting.room = snapshot("listening", 2);
        press(&mut app, Item::Activity);
        let job = take(&mut app, "meeting.intelligence");
        reply(
            &mut app,
            job,
            json!({"meeting_id":"meet_1", "segments":[{"id":"s1","source":"chat","text":"not speech"}]}),
        );
        assert!(frame(&app).contains("Waiting for speech"));
        let at = refresh_at(&app).unwrap();
        let poll = due(&mut app, at).unwrap();
        reply(&mut app, poll, snapshot("listening", 3));
        let audio = take(&mut app, "meeting.intelligence");
        reply(
            &mut app,
            audio,
            json!({"meeting_id":"meet_1", "segments":[{"id":"s2","source":"remote","text":"speech"}]}),
        );
        assert!(frame(&app).contains("Speech detected"));
        let at = refresh_at(&app).unwrap();
        let poll = due(&mut app, at).unwrap();
        let mut paused = snapshot("listening", 4);
        paused["reason"] = json!("Paused");
        reply(&mut app, poll, paused);
        assert!(!frame(&app).contains("Speech detected"));
    }
}

#[test]
fn asking_without_the_private_chat_returns_only_matching_evidence_and_opens_its_timestamp() {
    let mut app = live();
    app.id = Some("unrelated".into());
    app.meeting.room = captured("listening", 3);
    press(&mut app, Item::Ask);
    let intel = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        intel,
        json!({"meeting_id":"meet_1", "segments":[
            {"id":"lost", "source":"gap", "text":"crash report unavailable"},
            {"id":"chat", "source":"chat", "start_ms":458000, "text":"Mina will share the crash report on Friday."}
        ]}),
    );
    app.press(Key::Paste("Who owns the crash report?".into()), SIZE);
    assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
    let shown = frame(&app);
    for expected in ["Mina", "7:38", "Meet chat"] {
        assert!(shown.contains(expected), "{shown}");
    }
    assert!(!shown.contains("unavailable"));
    let rows = testing::grid(&view::frame(&app, SIZE)).rows();
    let row = rows.iter().position(|line| line.contains("7:38")).unwrap();
    let col = rows[row].find("7:38").unwrap();
    app.press(Key::Click { row, col }, SIZE);
    assert_eq!(app.meeting.screen, Screen::Transcript);
    assert_eq!(app.draft.text(), "private code review");
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Escape, SIZE);
    press(&mut app, Item::Ask);
    let intel = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        intel,
        json!({"meeting_id":"meet_1", "segments":[]}),
    );
    app.press(Key::Paste("Who owns the budget?".into()), SIZE);
    app.press(Key::Enter, SIZE);
    assert!(frame(&app).contains("No matching speech or Meet chat"));
}

#[test]
fn retained_meeting_rename_copy_export_search_and_bookmarks_use_only_the_opened_record() {
    let mut app = idle();
    app.meeting.history = Some(vec![
        json!({"meeting_id":"recap_2","title":"Release planning","status":"stopped"}),
    ]);
    press(&mut app, Item::Past(0));
    let intel = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        intel,
        json!({"meeting_id":"recap_2", "summary":"Friday release", "segments":[
        {"id":"a", "source":"remote", "start_ms":2000, "text":"First words"},
        {"id":"b", "source":"chat", "start_ms":55000, "text":"Share the checklist"}
    ], "findings":[{"id":"one","status":"open","text":"Mali reviews","segment_ids":["b"]}]}),
    );
    assert!(
        matches!(key(&mut app,Key::Char('y'),SIZE), Next::Copy(text) if text=="Friday release")
    );
    app.press(Key::Char('r'), SIZE);
    app.press(Key::Paste("Roadmap".into()), SIZE);
    app.press(Key::Enter, SIZE);
    let rename = take(&mut app, "meeting.rename");
    assert_eq!(rename.call.request["meeting_id"], "recap_2");
    assert_eq!(rename.call.request["title"], "Roadmap");
    apply(
        &mut app,
        Outcome {
            serial: rename.serial,
            result: Ok(json!({"meeting_id":"recap_2", "title":"Roadmap"})),
        },
    );
    assert!(frame(&app).contains("Roadmap"));
    app.press(Key::Char('e'), SIZE);
    assert!(
        matches!(key(&mut app,Key::Char('1'),SIZE), Next::Export("meeting-summary",text) if text.contains("Friday release") && text.contains("Mali reviews") && !text.contains("First words"))
    );
    app.press(Key::Left, SIZE);
    app.press(Key::Home, SIZE);
    app.press(Key::Char('b'), SIZE);
    app.press(Key::Char('B'), SIZE);
    assert!(frame(&app).contains("First words"));
    assert!(!frame(&app).contains("Share the checklist"));
    app.press(Key::Char('B'), SIZE);
    app.press(Key::Char('/'), SIZE);
    app.press(Key::Paste("checklist".into()), SIZE);
    app.press(Key::Enter, SIZE);
    assert!(!frame(&app).contains("First words"));
    assert!(frame(&app).contains("Share the checklist"));
    app.press(Key::Char('e'), SIZE);
    assert!(
        matches!(key(&mut app,Key::Char('2'),SIZE), Next::Export("meeting-transcript",text) if text.contains("First words") && text.contains("Share the checklist") && text.contains("0:55"))
    );
    app.press(Key::Escape, SIZE);
    assert!(frame(&app).contains("Roadmap"));
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn a_stopped_capture_reopens_from_recent_meetings_even_after_the_service_returns_idle() {
    let mut app = live();
    app.meeting.room = captured("listening", 3);
    press(&mut app, Item::Leave);
    let leave = take(&mut app, "meeting.leave");
    reply(&mut app, leave, captured("left", 4));
    let first = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        first,
        json!({"meeting_id":"meet_1", "summary":"Draft recap"}),
    );
    assert!(frame(&app).contains("Draft recap"));
    app.press(Key::Escape, SIZE);
    assert!(frame(&app).contains("Recent meetings"));
    let list = take(&mut app, "meeting.list");
    reply_list(
        &mut app,
        list,
        json!([{"meeting_id":"meet_1","title":"Planning","status":"stopped"}]),
    );
    app.press(Key::Escape, SIZE);
    open(&mut app);
    let current = take(&mut app, "meeting.snapshot");
    assert!(current.call.request.get("meeting_id").is_none());
    reply(&mut app, current, idle_room());
    let list = take(&mut app, "meeting.list");
    reply_list(
        &mut app,
        list,
        json!([{"meeting_id":"meet_1","title":"Planning","status":"stopped"}]),
    );
    press(&mut app, Item::Past(0));
    let intel = take(&mut app, "meeting.intelligence");
    assert_eq!(intel.call.request["meeting_id"], "meet_1");
    reply(
        &mut app,
        intel,
        json!({"meeting_id":"meet_1", "summary":"Final recap"}),
    );
    let shown = frame(&app);
    assert!(
        shown.contains("Final recap") && !shown.contains("Draft recap"),
        "{shown}"
    );
}
