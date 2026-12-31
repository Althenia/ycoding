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
            result: Ok(Answer::Text(result)),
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
            result: Ok(Answer::Text(list)),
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

fn pending_room() -> App {
    let mut app = idle();
    press(&mut app, Item::Start);
    let start = take(&mut app, "meeting.start");
    reply(&mut app, start, offer("ready", "pending", 2));
    app
}

fn pending_in_chat() -> App {
    let mut app = pending_room();
    app.press(Key::Escape, SIZE);
    assert!(matches!(app.modal, Modal::None));
    app
}

fn consent_read(app: &mut App) -> Job {
    let at = refresh_at(app).unwrap();
    assert!(due(app, at - Duration::from_millis(1)).is_none());
    let poll = due(app, at).unwrap();
    assert_eq!(poll.call.scope, Scope::Location(app.location.clone()));
    assert_eq!(poll.call.operation, "meeting.snapshot");
    assert_eq!(
        poll.call.request,
        json!({"meeting_id":"meet_1", "include_transcript_channels":true, "query":{}})
    );
    assert!(due(app, at + Duration::from_secs(10)).is_none());
    poll
}

#[test]
fn consent_in_chat_survives_resize_without_covering_navigation_or_reoffering() {
    use crate::{atelier::Intent, rail::Panel};

    let mut app = pending_in_chat();
    let refresh = refresh_at(&app).unwrap();
    for size in [
        (79, 24),
        SIZE,
        (81, 24),
        (119, 32),
        (120, 32),
        (168, 48),
        SIZE,
    ] {
        app.set_terminal_width(size.0);
        let rows = testing::grid(&view::frame(&app, size)).rows();
        let header = &rows[1];
        let text = rows.join("\n");
        assert_eq!(
            text.matches("Waiting for local consent").count(),
            1,
            "{size:?}: {text}"
        );
        assert!(header.contains("Private"), "{size:?}: {header}");
        if size == SIZE {
            assert!(header.contains("Waiting for local consent"), "{header}");
        }
        if size == (168, 48) {
            assert!(
                header.contains("Private · /meetings · Waiting for local consent"),
                "{header}"
            );
        }
        assert!(!text.contains("Meeting: live"));
        let hits = view::hotspots(&app, size);
        let check = |label: &str, intent| {
            let (prefix, _) = header
                .split_once(label)
                .unwrap_or_else(|| panic!("{size:?}: {label} in {header}"));
            let col = terminal::cell_width(prefix);
            let span = col..col + terminal::cell_width(label);
            assert!(
                hits.iter()
                    .any(|hit| hit.row == 1 && hit.cols == span && hit.intent == intent),
                "{size:?}: {label} in {header}"
            );
        };
        check(
            if size.0 < 110 {
                "F2  Menu"
            } else {
                "F2  All screens"
            },
            Intent::Finder,
        );
        if size.0 < 120 {
            check("Panels ▾", Intent::Panel(Panel::Menu));
        } else {
            check("Sessions ›", Intent::Panel(Panel::Sessions));
            check("Changes ‹", Intent::Panel(Panel::Evidence));
        }
    }
    assert_eq!(app.draft.text(), "private code review");
    assert_eq!(refresh_at(&app), Some(refresh));
    let poll = consent_read(&mut app);
    reply(&mut app, poll, offer("ready", "denied", 3));
    assert!(!frame(&app).contains("Waiting for local consent"));
    assert!(!frame(&app).contains("Meeting: live"));
    assert_eq!(app.meeting.capture_status(), Some("Permission denied"));
    let poll = consent_read(&mut app);
    reply(&mut app, poll, room("denied", 4));
    assert_eq!(app.meeting.phase(), "denied");
    assert!(refresh_at(&app).is_none());
    assert!(due(&mut app, Instant::now() + Duration::from_secs(10)).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn consent_in_chat_pause_feedback_cannot_outlive_a_snapshot_or_disconnect() {
    for stale in ["fresh", "read failed", "disconnected"] {
        let mut app = pending_room();
        app.transcript.info = json!({"title":"Interview"});
        press(&mut app, Item::Transcript);
        let notes = take(&mut app, "meeting.intelligence");
        reply(
            &mut app,
            notes,
            json!({"meeting_id":"meet_1", "segments":[]}),
        );
        app.press(Key::Char('p'), SIZE);
        assert!(frame(&app).contains("Waiting for local consent"));
        app.press(Key::Escape, SIZE);
        app.press(Key::Escape, SIZE);
        assert!(matches!(app.modal, Modal::None));
        let wide = |app: &App| {
            testing::grid(&view::frame(app, (168, 48)))
                .rows()
                .join("\n")
        };
        assert!(wide(&app).contains("Waiting for local consent"));
        if stale == "disconnected" {
            app.meeting.disconnected();
        } else if stale == "read failed" {
            let poll = consent_read(&mut app);
            apply(
                &mut app,
                Outcome {
                    serial: poll.serial,
                    result: Err("Snapshot failed".into()),
                },
            );
        }
        if stale != "fresh" {
            let text = wide(&app);
            assert!(
                !text.contains("Waiting for local consent") && !text.contains("Meeting: live"),
                "{stale}: {text}"
            );
        }
        let poll = consent_read(&mut app);
        reply(&mut app, poll, offer("listening", "flowing", 3));
        let text = wide(&app);
        assert!(
            text.contains("Audio flowing")
                && text.contains("Meeting: live")
                && !text.contains("Waiting for local consent"),
            "{stale}: {text}"
        );
        assert_eq!(app.draft.text(), "private code review");
    }
}

#[test]
fn consent_in_chat_keeps_safety_review_and_model_status_and_is_session_scoped() {
    use crate::{atelier::Intent, decision};

    let mut app = pending_in_chat();
    app.transcript.info = json!({"title":"Review"});
    app.autonomy["effective"]["execution"] = json!("full_access");
    app.repair_notice = Some("Repair Session, not kept".into());
    app.decisions.push(
        decision::Pending::parse(
            decision::Kind::Review,
            "ses_room",
            &json!({"sessionID":"ses_room", "itemID":"review_1", "payload":{"type":"permission"}}),
        )
        .unwrap(),
    );
    app.preferred_models
        .insert(app.id.clone(), json!({"providerID":"local", "id":"next"}));
    for error in [None, Some("Read failed")] {
        app.session_sync_error = error.map(str::to_owned);
        let rows = testing::grid(&view::frame(&app, SIZE)).rows();
        let header = &rows[1];
        let footer = &rows[SIZE.1 - 3];
        let status = if error.is_some() {
            "Read failed · Ctrl+R"
        } else {
            "Model pending"
        };
        assert!(
            header.contains(status) && header.contains("Review 1"),
            "{header}"
        );
        assert!(
            footer.contains("Full Access") && footer.contains("Repair Session, not kept"),
            "{footer}"
        );
        let text = rows.join("\n");
        assert!(
            text.contains("Private") && !text.contains("Meeting: live"),
            "{text}"
        );
        assert_eq!(
            text.matches("Waiting for local consent").count(),
            1,
            "{text}"
        );
        let start = terminal::cell_width(header.split_once("Review 1").unwrap().0);
        assert!(view::hotspots(&app, SIZE).iter().any(|spot| spot.row == 1
            && spot.cols == (start..start + 8)
            && spot.intent == Intent::Review));
    }
    assert_eq!(app.decisions.len(), 1);
    assert_eq!(app.draft.text(), "private code review");
    app.id = Some("ses_elsewhere".into());
    let foreign = frame(&app);
    assert!(
        !foreign.contains("Waiting for local consent") && !foreign.contains("Private"),
        "{foreign}"
    );
    app.id = Some("ses_room".into());
    app.meeting.disconnected();
    assert!(!frame(&app).contains("Waiting for local consent"));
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
        app.capabilities.meeting_model = Some("gemini-4-live".into());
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
        app.capabilities.meeting_model = Some("gemini-4-live".into());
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
        assert_eq!(join.call.request["mode"], "when-addressed");
        assert_eq!(join.call.request["speaking_enabled"], false);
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
            result: Ok(Answer::Text(
                json!({"meeting_id":"recap_2", "title":"Roadmap"}),
            )),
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

#[test]
fn engineering_review_keeps_the_draft_and_routes_chosen_evidence_without_speech() {
    let mut app = idle();
    assert!(frame(&app).contains("Engineering"));
    app.press(Key::Char('e'), SIZE);
    let list = take(&mut app, "meeting.review");
    assert!(list.call.request.get("meeting_id").is_none());
    let card = json!({"meeting":{"meeting_id":"m1","session_id":"ses_room","title":"Contract scope","status":"stopped","created_at":"2026-01-10T12:00:00Z","updated_at":"2026-01-10T13:00:00Z"},"source":"YMinutes","coverage":"Partial","unresolved":1,"revision":"v2"});
    reply(
        &mut app,
        list,
        json!({"project":"API","cards":[card],"moments":[],"conclusions":[]}),
    );
    assert!(frame(&app).contains("Contract scope") && frame(&app).contains("Partial"));
    app.press(Key::Enter, SIZE);
    let review = take(&mut app, "meeting.review");
    assert_eq!(review.call.request["meeting_id"], "m1");
    let page = json!({"project":"API","cards":[card],"moments":[{"segment":{"id":"s","text":"ไม่บังคับ data_date","start_ms":2300,"source":"remote"},"sequence":1,"revision":2,"finalised":true,"raw_text":"required","track":"mixed"}],"conclusions":[{"finding":{"id":"fact","status":"unconfirmed","text":"Keep optional","segment_ids":["s"]},"revision":"f1","kind":"impact","acceptance":"Check missing value","citations":[{"id":"c","path":"api.json","first_line":2,"last_line":2,"revision":"rev-1","excerpt":"optional"}]}]});
    reply(&mut app, review, page.clone());
    assert!(frame(&app).contains("Keep optional"));
    app.press(Key::Enter, SIZE);
    let focus = take(&mut app, "meeting.review");
    assert_eq!(focus.call.request["finding_id"], "fact");
    reply(&mut app, focus, page);
    let shown = frame(&app);
    for required in [
        "data_date",
        "00:02.300",
        "api.json",
        "rev-1",
        "Check missing value",
        "unconfirmed",
    ] {
        assert!(shown.contains(required), "{required}: {shown}");
    }
    app.press(Key::Char('d'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('y'), SIZE);
    let approve = take(&mut app, "meeting.revise");
    assert_eq!(approve.call.request["action"], "confirm");
    assert_eq!(approve.call.request["revision"], "f1");
    assert_eq!(approve.call.request["meeting_id"], "m1");
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn keyboard_package_import_requires_a_choice_and_never_arms_capture() {
    let mut app = idle();
    app.press(Key::Char('i'), SIZE);
    assert!(frame(&app).contains("Import"));
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Paste("yminutes://demo/m1/package".into()), SIZE);
    app.press(Key::Enter, SIZE);
    let import = take(&mut app, "meeting.revise");
    assert_eq!(import.call.request["session_id"], "ses_room");
    assert_eq!(import.call.request["action"], "import");
    assert_eq!(import.call.request["package"], "yminutes://demo/m1/package");
    assert!(import.call.request.get("provider").is_none());
    assert!(import.call.request.get("meeting_id").is_none());
    assert_eq!(app.draft.text(), "private code review");
}

fn review_card(id: &str, title: &str) -> Value {
    json!({
        "meeting":{"meeting_id":id,"session_id":"ses_origin","title":title,"status":"stopped",
            "created_at":"2026-01-10T12:00:00Z","updated_at":"2026-01-10T13:00:00Z"},
        "source":"YMinutes","coverage":"Partial","unresolved":1,"revision":"card-v3"
    })
}

fn review_page() -> Value {
    json!({
        "project":"API", "cards":[review_card("m2", "API contract")],
        "moments":[{"segment":{"id":"s2","text":"ถอนข้อเสนอ ไม่บังคับ data_date", "start_ms":2300,
            "end_ms":3199,"source":"remote","translated_text":"Keep the field optional"},
            "sequence":2,"revision":3,"finalised":true,"raw_text":"เสนอให้ data_date เป็น required",
            "source_id":"source-A","evidence_id":"sample-B","evidence_revision":7,
            "track":"mixed","languages":["th","en"]}],
        "conclusions":[{"finding":{"id":"scope","status":"confirmed","text":"Keep data_date optional","segment_ids":["s2"]},
            "revision":"finding-v4","kind":"task","acceptance":"Check missing value",
            "citations":[{"id":"c","path":"src/api.json","first_line":2,"last_line":5,
                "revision":"commit-117","excerpt":"  data_date:  optional"}]}]
    })
}

fn review(app: &mut App, page: &Value) {
    let read = take(app, "meeting.review");
    reply(app, read, page.clone());
}

fn review_app(page: &Value, focus: bool) -> App {
    let mut app = idle();
    app.transcript.info = json!({"id":app.id,"scope":"bound","location":{"directory":app.location.directory,"workspaceID":app.location.workspace_id}});
    app.epoch = "epoch_fixture".into();
    app.press(Key::Char('e'), SIZE);
    review(&mut app, &json!({"project":"API", "cards":page["cards"]}));
    app.press(Key::Enter, SIZE);
    review(&mut app, page);
    if focus {
        app.press(Key::Enter, SIZE);
        review(&mut app, page);
    }
    app
}

fn reader_body(app: &App, size: (usize, usize)) -> String {
    let (x, y, w, h) = crate::dialog::page_geometry(size);
    let grid = testing::grid(&view::frame(app, size));
    (y..y + h)
        .map(|at| {
            grid.row(at)[x..x + w]
                .iter()
                .map(testing::GridCell::symbol)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn engineering_pairs_revision_bound_code_and_timed_thai_without_erasing_either_ink() {
    use crate::chrome::{ACTIVE, INFO, SELECTED, TOOL};
    let mut app = review_app(&review_page(), true);
    for (name, mode) in [
        ("ycoding", "dark"),
        ("ycoding", "light"),
        ("high-contrast", "dark"),
        ("monochrome", "dark"),
    ] {
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme":{"name":name,"mode":mode},"animations":false}),
        ));
        for size in [
            (113, 30),
            (114, 30),
            (119, 32),
            (132, 32),
            (134, 32),
            (168, 48),
        ] {
            let grid = testing::grid(&view::frame(&app, size));
            let body = reader_body(&app, size);
            let locate = |needle: &str| {
                grid.rows()
                    .iter()
                    .enumerate()
                    .find_map(|(y, line)| {
                        let offset = line.find(needle)?;
                        Some((terminal::cell_width(&line[..offset]), y))
                    })
                    .unwrap_or_else(|| panic!("{name} {mode} {size:?}: {needle}\n{body}"))
            };
            let (code, row) = locate("src/api.json:2–5");
            let (time, _) = locate("00:02.300–00:03.199");
            let wide = matches!(size.0, 114 | 134 | 168);
            assert_eq!(time > code + 20, wide, "{size:?}\n{body}");
            let ink = |color| testing::rgb(crate::theme::resolve(&app, color));
            assert_eq!(grid.row(row)[code].fg, ink(TOOL), "{body}");
            let (x, y) = locate("API contract");
            assert!(grid.row(y)[x].bold);
            assert_eq!(grid.row(y)[x].fg, ink(INFO));
            let (x, y) = locate("▌ task");
            assert_eq!(grid.row(y)[x].fg, ink(ACTIVE));
            assert_eq!(grid.row(y)[x].bg, ink(SELECTED));
            for text in [
                "card-v3",
                "finding-v4",
                "commit-117",
                "  data_date:  optional",
                "source-A",
                "sample-B",
                "r7",
                "r3",
                "ถอนข้อเสนอ ไม่บังคับ data_date",
                "เสนอให้ data_date เป็น required",
                "Keep the field optional",
                "speaker unknown",
            ] {
                assert!(
                    body.contains(text),
                    "{name} {mode} {size:?} missing {text}\n{body}"
                );
            }
            if matches!(size, (113, 30) | (114, 30) | (168, 48)) && name == "ycoding" {
                capture(&app, &format!("engineering-{mode}"), size);
            }
            if wide {
                app.press(Key::Right, size);
                let resized = testing::grid(&view::frame(&app, size));
                let moved = resized
                    .rows()
                    .iter()
                    .find_map(|line| {
                        line.find("00:02.300")
                            .map(|at| terminal::cell_width(&line[..at]))
                    })
                    .unwrap();
                assert!(moved > time, "{body}");
                app.press(Key::Left, size);
            }
        }
    }
}

#[test]
fn engineering_compact_paging_reaches_every_line_and_reverses_from_the_actual_end() {
    let mut page = review_page();
    let lines = (0..65)
        .map(|i| format!("บันทึก{i:02} ไม่ใช่ค่าเริ่มต้น"))
        .collect::<Vec<_>>();
    page["conclusions"][0]["citations"][0]["excerpt"] = json!(lines.join("\n"));
    page["moments"][0]["segment"]["text"] = json!("กิ่".repeat(90) + " ท้าย\u{1b}[2J\u{202e}");
    let mut app = review_app(&page, true);
    for size in [(28, 10), (40, 14), SIZE, (110, 50), (168, 48)] {
        app.press(Key::Home, size);
        let first = capture(&app, "engineering-start", size);
        assert!(first.contains("API contract"), "{first}");
        let mut seen = String::new();
        for _ in 0..110 {
            let body = reader_body(&app, size);
            assert!(!body.contains(['\u{1b}', '\u{202e}']));
            seen.push_str(&body);
            app.press(Key::PageDown, size);
            if reader_body(&app, size) == body {
                break;
            }
        }
        for line in &lines {
            assert!(seen.contains(line), "{size:?} skipped {line}");
        }
        assert!(
            seen.contains("กิ่กิ่กิ่") && seen.contains("ท้าย") && seen.contains("\\u{1b}"),
            "{size:?}"
        );
        let last = reader_body(&app, size);
        for _ in 0..6 {
            app.press(Key::PageDown, size);
        }
        assert_eq!(reader_body(&app, size), last);
        app.press(Key::PageUp, size);
        assert_ne!(reader_body(&app, size), last, "{size:?}");
    }
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn engineering_return_and_refresh_follow_ids_instead_of_reordered_positions() {
    let mut app = idle();
    app.press(Key::Char('e'), SIZE);
    let old = json!({"cards":[review_card("m1","First"),review_card("m2","API contract")],"cursor":"older"});
    review(&mut app, &old);
    app.press(Key::Down, SIZE);
    let selected = reader_body(&app, SIZE);
    app.press(Key::Char('n'), SIZE);
    let next = take(&mut app, "meeting.review");
    assert_eq!(next.call.request["cursor"], "older");
    reply(&mut app, next, json!({"cards":[review_card("m3","Other")]}));
    app.press(Key::Escape, SIZE);
    review(&mut app, &old);
    assert_eq!(reader_body(&app, SIZE), selected);
    app.press(Key::Enter, SIZE);
    review(&mut app, &review_page());
    app.press(Key::Escape, SIZE);
    let changed = json!({"cards":[review_card("new","Inserted"),review_card("m1","First"),review_card("m2","API contract")]});
    review(&mut app, &changed);
    app.press(Key::Enter, SIZE);
    let read = take(&mut app, "meeting.review");
    assert_eq!(read.call.request["meeting_id"], "m2");
    app.press(Key::Escape, SIZE);
    reply(&mut app, read, review_page());
    review(
        &mut app,
        &json!({"cards":[review_card("m3","Replacement")]}),
    );
    app.press(Key::Enter, SIZE);
    assert!(
        due(&mut app, Instant::now()).is_none(),
        "removed selection must not silently open a different meeting"
    );
    app.press(Key::Home, SIZE);
    app.press(Key::Enter, SIZE);
    assert_eq!(
        take(&mut app, "meeting.review").call.request["meeting_id"],
        "m3"
    );
}

#[test]
fn engineering_unavailable_stale_and_ambiguous_citations_never_offer_or_send_work() {
    for reason in [
        "changed",
        "missing",
        "ambiguous",
        "provisional",
        "unavailable",
        "missing-work",
        "blank",
    ] {
        let mut page = review_page();
        match reason {
            "changed" => page["conclusions"][0]["stale_reason"] = json!("Evidence corrected"),
            "missing" => page["moments"] = json!([]),
            "ambiguous" => page["moments"] = json!([page["moments"][0], page["moments"][0]]),
            "provisional" => page["moments"][0]["finalised"] = json!(false),
            "unavailable" => {
                page["conclusions"][0]["citations"][0]["issue"] = json!("Stale source")
            }
            "missing-work" => page["conclusions"][0]["work_state"] = json!("unavailable"),
            _ => page["conclusions"][0]["acceptance"] = json!("   "),
        }
        let mut app = review_app(&review_page(), false);
        app.press(Key::Enter, SIZE);
        review(&mut app, &page);
        let shown = frame(&app);
        assert!(
            !shown.contains("d draft") && !shown.contains("w start"),
            "{reason}\n{shown}"
        );
        for key in ['d', 'w'] {
            app.press(Key::Char(key), SIZE);
            assert!(due(&mut app, Instant::now()).is_none(), "{reason}: {key}");
        }
        if reason == "changed" {
            app.press(Key::Char('r'), SIZE);
            assert!(due(&mut app, Instant::now()).is_none());
            assert!(shown.contains("Evidence corrected"));
        }
    }
}

#[test]
fn engineering_handoff_requires_distinct_presses_and_reflects_only_recorded_work() {
    let mut page = review_page();
    let mut app = review_app(&page, true);
    for key in [
        Key::Char('w'),
        Key::Enter,
        Key::Repeat(Box::new(Key::Char('d'))),
    ] {
        app.press(key, SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.press(Key::Char('d'), SIZE);
    let draft = take(&mut app, "meeting.revise");
    assert_eq!(
        draft.call.request,
        json!({"request_id":draft.call.request["request_id"],"query":{},"action":"draft","meeting_id":"m2","finding_id":"scope","revision":"finding-v4"})
    );
    app.press(Key::Char('d'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    reply(
        &mut app,
        draft,
        json!({"meeting_id":"m2","session_id":"ses_work","state":"draft"}),
    );
    app.press(Key::Char('w'), SIZE);
    page["conclusions"][0]["work_session"] = json!("ses_work");
    page["conclusions"][0]["work_state"] = json!("draft");
    page["conclusions"][0]["revision"] = json!("finding-v5");
    review(&mut app, &page);
    let shown = frame(&app);
    assert!(
        shown.contains("ses_work")
            && shown.contains("draft")
            && shown.contains("Check missing value"),
        "{shown}"
    );
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_work"));
    for key in [Key::Char('d'), Key::Repeat(Box::new(Key::Char('w')))] {
        app.press(key, SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.press(Key::Char('w'), SIZE);
    let start = take(&mut app, "meeting.revise");
    assert_eq!(start.call.request["action"], "implement");
    assert_eq!(start.call.request["revision"], "finding-v5");
    reply(
        &mut app,
        start,
        json!({"meeting_id":"m2","session_id":"ses_work","state":"pending"}),
    );
    for state in ["pending", "running", "interrupted", "failed", "completed"] {
        page["conclusions"][0]["work_state"] = json!(state);
        page["conclusions"][0]["diff"] = json!("src/check.rs");
        page["conclusions"][0]["verification"] = json!("Shell exit 1");
        review(&mut app, &page);
        let shown = reader_body(&app, (168, 48));
        for text in [state, "Shell exit 1", "src/check.rs"] {
            assert!(shown.contains(text), "{shown}");
        }
        app.press(Key::Char('w'), SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
        if state != "completed" {
            app.press(Key::Char('g'), SIZE);
        }
    }
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_multiline_diff_preserves_patch_spacing_and_separate_verification() {
    let mut page = review_page();
    let work = &mut page["conclusions"][0];
    work["work_session"] = json!("ses_work");
    work["work_state"] = json!("completed");
    work["diff"] = json!(
        "--- api.rs\n+++ api.rs\n@@ -2 +2 @@\n-    date: Date,\n+    date: Option,\n\n  next  field\n+\tไทย\u{1b}[2J\u{202e}"
    );
    work["verification"] = json!("cargo test  api\n  ok  1 passed\n  not run  2");
    let mut app = review_app(&page, true);
    for size in [(168, 48), (80, 42)] {
        let shown = reader_body(&app, size);
        let rows = shown.lines().collect::<Vec<_>>();
        let start = rows
            .iter()
            .position(|row| row.contains("--- api.rs"))
            .unwrap();
        for (i, expected) in [
            "--- api.rs",
            "+++ api.rs",
            "@@ -2 +2 @@",
            "-    date: Date,",
            "+    date: Option,",
            "",
            "  next  field",
            "+    ไทย\\u{1b}[2J\\u{202e}",
        ]
        .into_iter()
        .enumerate()
        {
            let actual = rows[start + i];
            assert_eq!(
                actual,
                format!(" {expected}").trim_end(),
                "{size:?} diff row {i}\n{shown}"
            );
        }
        for required in [
            "Changes",
            "Verification",
            "cargo test  api",
            "  ok  1 passed",
            "  not run  2",
            "src/api.json:2–5",
            "00:02.300",
        ] {
            assert!(
                shown.contains(required),
                "{size:?} missing {required}\n{shown}"
            );
        }
        assert!(!shown.contains(['\u{1b}', '\u{202e}']));
        app.press(Key::Char('c'), size);
        assert!(view::frame(&app, size).cursor.is_some());
        app.press(Key::Escape, size);
        assert_eq!(reader_body(&app, size), shown);
    }
    assert_eq!(app.draft.text(), "private code review");
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn engineering_cancel_is_scoped_and_a_late_analysis_cannot_replace_the_refresh() {
    let mut app = review_app(&review_page(), false);
    app.press(Key::Char('a'), SIZE);
    app.press(Key::Paste("Where does data_date disagree?".into()), SIZE);
    app.press(Key::Tab, SIZE);
    app.press(Key::Paste("api.json#L2-L5\ntest.py".into()), SIZE);
    app.press(Key::Enter, SIZE);
    let analyze = take(&mut app, "meeting.revise");
    assert_eq!(
        analyze.call.request,
        json!({"query":{},"request_id":analyze.call.request["request_id"],"meeting_id":"m2","revision":"card-v3","action":"analyze","session_id":"ses_room","paths":["api.json#L2-L5","test.py"],"text":"Where does data_date disagree?"})
    );
    assert!(frame(&app).contains("x cancel"));
    app.press(Key::Repeat(Box::new(Key::Char('x'))), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('x'), SIZE);
    let cancel = take(&mut app, "meeting.revise");
    assert_eq!(
        cancel.call.request,
        json!({"query":{},"request_id":cancel.call.request["request_id"],"meeting_id":"m2","action":"cancel"})
    );
    let pending = frame(&app);
    assert!(
        pending.contains("Cancel") && !pending.contains("interrupted"),
        "{pending}"
    );
    app.press(Key::Char('x'), SIZE);
    reply(
        &mut app,
        analyze,
        json!({"meeting_id":"m2","state":"reviewed"}),
    );
    assert!(due(&mut app, Instant::now()).is_none());
    reply(
        &mut app,
        cancel,
        json!({"meeting_id":"m2","state":"interrupted"}),
    );
    let mut page = review_page();
    page["state"] = json!("interrupted");
    review(&mut app, &page);
    assert!(frame(&app).contains("interrupted"));
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_disconnect_and_failed_reads_keep_the_subject_but_never_replay() {
    let mut app = review_app(&review_page(), true);
    app.press(Key::Char('d'), SIZE);
    let lost = take(&mut app, "meeting.revise");
    app.meeting.disconnected();
    app.online = false;
    assert!(frame(&app).contains("Offline"));
    app.online = true;
    assert!(due(&mut app, Instant::now() + Duration::from_secs(30)).is_none());
    app.press(Key::Char('d'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('g'), SIZE);
    let fresh = take(&mut app, "meeting.review");
    reply(
        &mut app,
        lost,
        json!({"meeting_id":"m2","session_id":"ses_old","state":"draft"}),
    );
    apply(
        &mut app,
        Outcome {
            serial: fresh.serial,
            result: Err("Review denied · old revision".into()),
        },
    );
    let shown = frame(&app);
    assert!(
        shown.contains("Review denied")
            && shown.contains("Keep data_date optional")
            && !shown.contains("d draft"),
        "{shown}"
    );
    app.press(Key::Char('g'), SIZE);
    let mut page = review_page();
    page["conclusions"][0]["work_session"] = json!("ses_actual");
    page["conclusions"][0]["work_state"] = json!("pending");
    review(&mut app, &page);
    let shown = frame(&app);
    assert!(
        shown.contains("ses_actual") && !shown.contains("ses_old") && !shown.contains("denied"),
        "{shown}"
    );
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_unknown_import_requires_a_read_instead_of_another_upload() {
    let mut app = idle();
    app.press(Key::Char('i'), SIZE);
    app.press(Key::Paste("sample.wav".into()), SIZE);
    app.press(Key::Tab, SIZE);
    app.press(Key::Enter, SIZE);
    let import = take(&mut app, "meeting.revise");
    assert_eq!(import.call.request["provider"], "google");
    apply(
        &mut app,
        Outcome {
            serial: import.serial,
            result: Err("Connection lost".into()),
        },
    );
    assert!(frame(&app).contains("Connection lost"));
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('g'), SIZE);
    let read = take(&mut app, "meeting.review");
    assert!(read.call.request.get("meeting_id").is_none());
    reply(&mut app, read, json!({"cards":[]}));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn engineering_editor_owns_printable_input_and_respects_the_prompt_binding() {
    let mut app = idle();
    app.keymap = crate::keymap::Keymap::new(
        &json!({"dialog.prompt.submit":"ctrl+s","dialog.select.submit":"ctrl+o"}),
    );
    app.press(Key::Char('i'), SIZE);
    for c in "yminutes://example/package".chars() {
        app.press(Key::Char(c), SIZE);
    }
    let shown = frame(&app);
    assert!(
        shown.contains("yminutes://example/package")
            && shown.contains("⌃s")
            && !shown.contains("Enter import"),
        "{shown}"
    );
    app.press(Key::Enter, SIZE);
    app.press(Key::Repeat(Box::new(Key::Ctrl('s'))), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Ctrl('s'), SIZE);
    let import = take(&mut app, "meeting.revise");
    assert_eq!(import.call.request["package"], "yminutes://example/package");
    reply(
        &mut app,
        import,
        json!({"meeting_id":"m2","state":"imported"}),
    );
    review(&mut app, &review_page());
    assert!(frame(&app).contains("⌃o"));
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Ctrl('o'), SIZE);
    assert_eq!(
        take(&mut app, "meeting.review").call.request["finding_id"],
        "scope"
    );
}

#[test]
fn engineering_passive_is_local_explicit_and_stops_only_the_originating_recording() {
    let mut app = idle();
    assert!(frame(&app).contains("Passive"));
    app.press(Key::Char('p'), SIZE);
    let opened = capture(&app, "passive", (40, 14));
    assert!(
        opened.contains("Device ID") && opened.contains("Provider") && opened.contains("Source"),
        "{opened}"
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Paste("device-2".into()), SIZE);
    app.press(Key::Tab, SIZE);
    app.press(Key::Right, SIZE);
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Tab, SIZE);
    app.press(Key::Right, SIZE);
    app.press(Key::Enter, SIZE);
    let start = take(&mut app, "meeting.revise");
    assert_eq!(
        start.call.request,
        json!({"request_id":start.call.request["request_id"],"query":{},"action":"passive-start","session_id":"ses_room","device":"device-2","provider":"google","track":"mic"})
    );
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    reply(
        &mut app,
        start,
        json!({"meeting_id":"meet_passive_2","state":"recording"}),
    );
    let mut card = review_card("meet_passive_2", "Monitor");
    card["meeting"]["status"] = json!("recording");
    card["meeting"]["session_id"] = json!("ses_room");
    review(&mut app, &json!({"cards":[card]}));
    assert!(frame(&app).contains("Stop"));
    let mut card = review_card("meet_passive_2", "Previously opened");
    card["meeting"]["status"] = json!("recording");
    let mut reopened = review_app(&json!({"cards":[card]}), false);
    reopened.press(Key::Char('P'), SIZE);
    let stop = take(&mut reopened, "meeting.revise");
    assert_eq!(
        stop.call.request,
        json!({"request_id":stop.call.request["request_id"],"query":{},"action":"passive-stop","meeting_id":"meet_passive_2","session_id":"ses_origin"})
    );
    reopened.press(Key::Char('P'), SIZE);
    assert!(due(&mut reopened, Instant::now()).is_none());
    reply(
        &mut reopened,
        stop,
        json!({"meeting_id":"meet_passive_2","state":"imported"}),
    );
    review(
        &mut reopened,
        &json!({"cards":[review_card("meet_passive_2","Previously opened")]}),
    );
    reopened.press(Key::Char('P'), SIZE);
    assert!(due(&mut reopened, Instant::now()).is_none());
    assert_eq!(reopened.draft.text(), "private code review");
}

#[test]
fn engineering_recap_keeps_export_and_returns_to_the_original_record_and_scroll() {
    let mut app = idle();
    app.meeting.history = Some(vec![json!({"meeting_id":"m2","title":"Original recap"})]);
    press(&mut app, Item::Past(0));
    let read = take(&mut app, "meeting.intelligence");
    reply(
        &mut app,
        read,
        json!({"meeting_id":"m2","summary":"Retained line\n".repeat(50)}),
    );
    app.press(Key::PageDown, SIZE);
    let before = frame(&app);
    assert!(
        before.contains("E Engineering") && before.contains("e Export"),
        "{before}"
    );
    app.press(Key::Char('E'), SIZE);
    let review = take(&mut app, "meeting.review");
    assert_eq!(review.call.request["meeting_id"], "m2");
    reply(&mut app, review, review_page());
    app.press(Key::Escape, SIZE);
    assert_eq!(frame(&app), before);
    app.press(Key::Char('e'), SIZE);
    assert!(frame(&app).contains("Full transcript"));
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_f6_enters_the_same_private_reader_and_returns_to_the_chosen_row() {
    let mut app = app();
    app.press(Key::Function(6, false), SIZE);
    let caps = take(&mut app, "meeting.capabilities");
    reply(&mut app, caps, ready_caps());
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    let before = frame(&app);
    assert!(
        before.contains("Engineering") && before.contains("Import") && before.contains("Passive"),
        "{before}"
    );
    app.press(Key::Char('e'), SIZE);
    review(&mut app, &json!({"cards":[]}));
    assert!(frame(&app).contains("Engineering · Private"));
    app.press(Key::Escape, SIZE);
    assert_eq!(frame(&app), before);
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_private_translation_never_enables_legacy_room_speech() {
    for provider in [Some("google"), None] {
        let mut app = live();
        app.meeting.room["live_provider"] = json!(provider);
        app.meeting.room["live_model"] = json!("gemini-4-live-translate");
        let target = app.meeting.target().unwrap();
        assert!(!app.meeting.can_speak());
        assert!(!change(&mut app, &target, Control::Speak));
        app.meeting.room["speaking_enabled"] = json!(false);
        assert!(!change(&mut app, &target, Control::Enable));
        assert!(due(&mut app, Instant::now()).is_none());
        assert!(change(&mut app, &target, Control::Interrupt));
        assert_eq!(
            take(&mut app, "meeting.control").call.request["action"],
            "interrupt"
        );
    }
}

#[test]
fn engineering_passive_recovery_needs_a_known_status_source_id_and_session() {
    for (id, status, source, session, recover) in [
        (
            "meet_passive_1",
            "interrupted",
            "YMinutes",
            Some("ses_1"),
            true,
        ),
        (
            "meet_passive_1",
            "stopping",
            "YMinutes",
            Some("ses_1"),
            true,
        ),
        (
            "meet_passive_1",
            "unknown",
            "YMinutes",
            Some("ses_1"),
            false,
        ),
        ("meet_passive_1", "recording", "YMinutes", None, false),
        (
            "meet_not_passive",
            "recording",
            "YMinutes",
            Some("ses_1"),
            false,
        ),
        ("meet_passive_1", "recording", "Meet", Some("ses_1"), false),
    ] {
        let mut card = review_card(id, "Capture recovery");
        card["source"] = json!(source);
        card["meeting"]["status"] = json!(status);
        if let Some(session) = session {
            card["meeting"]["session_id"] = json!(session);
        } else {
            card["meeting"]
                .as_object_mut()
                .unwrap()
                .remove("session_id");
        }
        let mut app = review_app(&json!({"cards":[card]}), false);
        let shown = frame(&app);
        assert!(shown.contains(status), "{shown}");
        assert_eq!(shown.contains("P Recover"), recover, "{shown}");
        app.press(Key::Char('P'), SIZE);
        if recover {
            let request = take(&mut app, "meeting.revise").call.request;
            assert_eq!(request["session_id"], "ses_1");
            assert_eq!(request["meeting_id"], id);
            assert_eq!(request["action"], "passive-stop");
        } else {
            assert!(due(&mut app, Instant::now()).is_none());
        }
    }
}

#[test]
fn engineering_no_remote_or_anonymous_passive_start_and_no_provider_substitution() {
    for (remote, session) in [
        (true, Some("ses_room")),
        (false, None),
        (false, Some("ses_room")),
    ] {
        for (provider, choice) in [("google", Key::Right), ("openai", Key::Left)] {
            let mut app = idle();
            app.remote_runtime = remote;
            app.id = session.map(str::to_owned);
            app.press(Key::Char('p'), SIZE);
            for key in [
                Key::Paste("audio-id".into()),
                Key::Tab,
                Key::Right,
                Key::Right,
                Key::Right,
                Key::Tab,
                choice,
                Key::Enter,
            ] {
                app.press(key, SIZE);
            }
            assert!(due(&mut app, Instant::now()).is_none());
            let body = frame(&app);
            for required in ["Choose a source", provider, "Import", "screen evidence"] {
                assert!(body.contains(required), "{body}");
            }
            assert!(!body.contains("Source · screen"));
            for key in [Key::BackTab, Key::Left, Key::Enter] {
                app.press(key, SIZE);
            }
            if !remote && session.is_some() {
                let start = take(&mut app, "meeting.revise");
                assert_eq!(
                    start.call.request,
                    json!({"request_id":start.call.request["request_id"],"query":{},"action":"passive-start","session_id":"ses_room","device":"audio-id","provider":provider,"track":"remote"})
                );
            } else {
                assert!(due(&mut app, Instant::now()).is_none());
            }
        }
    }
}

#[test]
fn engineering_passive_device_must_be_exact() {
    for device in [" my-device", "my-device ", "my\ndevice"] {
        let mut app = idle();
        for key in [
            Key::Char('p'),
            Key::Paste(device.into()),
            Key::Tab,
            Key::Right,
            Key::Tab,
            Key::Right,
            Key::Enter,
        ] {
            app.press(key, SIZE);
        }
        assert!(due(&mut app, Instant::now()).is_none());
        assert!(frame(&app).contains("device ID"));
    }
}

#[test]
fn engineering_correct_and_cancel_keep_the_original_and_do_not_reuse_project_paths() {
    let mut page = review_page();
    page["sources"] = json!([{"id":"test-1","path":"tests/optional.rs","first_line":3,"last_line":7,"revision":"test-v9","excerpt":"assert_eq!(value, None);"}]);
    let mut app = review_app(&page, false);
    let shown = frame(&app);
    assert!(
        shown.contains("tests/optional.rs:3–7")
            && shown.contains("test-v9")
            && shown.contains("test-1"),
        "{shown}"
    );
    for key in [
        Key::Char('a'),
        Key::Tab,
        Key::Paste("cancelled.rs".into()),
        Key::Escape,
        Key::Char('a'),
        Key::Paste("Question".into()),
        Key::Enter,
    ] {
        app.press(key, SIZE);
    }
    let revise = take(&mut app, "meeting.revise");
    assert_eq!(revise.call.request["paths"], json!([]));
    assert!(revise.call.request.get("session_id").is_none());
    reply(
        &mut app,
        revise,
        json!({"meeting_id":"m2","state":"reviewed"}),
    );
    review(&mut app, &page);
    for key in [
        Key::Tab,
        Key::Char('c'),
        Key::Paste("cancel edit".into()),
        Key::Escape,
        Key::Char('c'),
        Key::Paste("ไม่บังคับ".into()),
        Key::Enter,
    ] {
        app.press(key, SIZE);
    }
    let edit = take(&mut app, "meeting.revise");
    assert_eq!(
        edit.call.request,
        json!({"query":{},"request_id":edit.call.request["request_id"],"action":"correct","meeting_id":"m2","segment_id":"s2","revision":"3","text":"ไม่บังคับ"})
    );
    reply(&mut app, edit, json!({"meeting_id":"m2","state":"correct"}));
    page["moments"][0]["revision"] = json!(4);
    page["moments"][0]["segment"]["text"] = json!("ไม่บังคับ");
    review(&mut app, &page);
    let shown = reader_body(&app, (132, 34));
    for value in [
        "r4",
        "ไม่บังคับ",
        "เสนอให้ data_date เป็น required",
        "sample-B",
        "r7",
    ] {
        assert!(shown.contains(value), "{shown}");
    }
    assert!(!shown.contains("cancel edit"));
}

#[test]
fn engineering_all_themes_preserve_text_and_cursor_at_actual_breakpoints() {
    let mut app = review_app(&review_page(), true);
    let names = crate::theme::names().collect::<Vec<_>>();
    let mut checked = 0;
    for name in &names {
        for mode in ["dark", "light"] {
            app.apply_settings(crate::settings::Settings::with(
                json!({"theme":{"name":name,"mode":mode},"animations":false}),
            ));
            assert_eq!(crate::history::theme(&app), *name);
            assert_eq!(crate::system::mode(&app), mode);
            for size in [
                (28, 10),
                (40, 14),
                (80, 24),
                (114, 31),
                (119, 32),
                (168, 48),
            ] {
                let grid = testing::grid(&view::frame(&app, size));
                assert_eq!((grid.width, grid.height), size);
                let rows = grid.rows().join("\n");
                assert!(
                    rows.contains("API contract") && rows.contains("Engineering · Private"),
                    "{name} {mode} {size:?}\n{rows}"
                );
                if size.0 >= 114 {
                    assert!(
                        rows.contains("ถอนข้อเสนอ ไม่บังคับ data_date")
                            && rows.contains("src/api.json:2–5"),
                        "{rows}"
                    );
                }
                let before = reader_body(&app, size);
                app.press(Key::Char('c'), size);
                let edit = view::frame(&app, size);
                let (x, y) = edit
                    .cursor
                    .unwrap_or_else(|| panic!("{name} {mode} {size:?} no correction caret"));
                assert!(usize::from(x) < size.0 && usize::from(y) < size.1);
                app.press(Key::Escape, size);
                assert_eq!(reader_body(&app, size), before);
                assert!(due(&mut app, Instant::now()).is_none());
                checked += 1;
            }
        }
    }
    println!(
        "Checked {} terminal themes, {checked} reader/editor size-mode pairs",
        names.len()
    );
}

#[test]
fn engineering_detail_pages_do_not_repeat_actions_or_mislabel_missing_provenance() {
    use crate::graphics::decode::tests::{png_bytes, solid};
    let mut page = media_page();
    page["cursor"] = json!("part-2");
    let mut slide = page["moments"][0].clone();
    slide["segment"] =
        json!({"id":"slide","source":"ocr","text":"data_date optional","start_ms":2300});
    slide.as_object_mut().unwrap().remove("raw_text");
    page["moments"][0] = slide.clone();
    slide["segment"] =
        json!({"id":"diagram","source":"visual","text":"API schema","start_ms":2400});
    slide["sequence"] = json!(2);
    slide["frame_id"] = json!("frame-x");
    slide["evidence_id"] = json!("diagram-B");
    page["moments"][1]["sequence"] = json!(3);
    page["moments"].as_array_mut().unwrap().insert(1, slide);
    let mut app = review_app(&page, false);
    app.press(Key::Tab, SIZE);
    app.press(Key::Char('f'), SIZE);
    let frame_job = take(&mut app, "meeting.revise");
    assert_eq!(frame_job.call.request["segment_id"], "slide");
    assert_eq!(frame_job.call.request["action"], "frame");
    assert_eq!(frame_job.call.request["session_id"], "ses_room");
    assert_eq!(frame_job.call.request["preview"], true);
    assert_eq!(frame_job.call.request["revision"], "5");
    let png = png_bytes(&solid(64, 36, [31, 42, 63, 255]));
    apply(
        &mut app,
        media_result(&frame_job, "slide", 5, "image/png", png),
    );
    assert!(!frame(&app).contains("yminutes://"));
    assert!(frame(&app).contains("image.png"));
    app.press(Key::Char('n'), SIZE);
    let next = take(&mut app, "meeting.review");
    assert_eq!(
        next.call.request,
        json!({"query":{},"meeting_id":"m2","cursor":"part-2","limit":50})
    );
    let mut second = review_page();
    second["moments"] = json!([{"segment":{"id":"s3","text":"ไม่ใช่คำพูดสุดท้าย"},"sequence":4,"finalised":false,"revision":1}]);
    reply(&mut app, next, second);
    let second = frame(&app);
    for required in ["Time unavailable", "Provisional", "ไม่ใช่คำพูดสุดท้าย"]
    {
        assert!(second.contains(required), "{second}");
    }
    for omitted in [
        "r7",
        "sample-B",
        "source-A",
        "image.png",
        "frame-x",
        "c correct",
        "l clip",
    ] {
        assert!(!second.contains(omitted), "{second}");
    }
    for key in ['f', 'l', 'c'] {
        app.press(Key::Char(key), SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.press(Key::Escape, SIZE);
    review(&mut app, &page);
    let returned = frame(&app);
    assert!(
        returned.contains("frame-x") && returned.contains("00:02.300"),
        "{returned}"
    );
    app.press(Key::Down, SIZE);
    app.press(Key::Char('l'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Down, SIZE);
    app.press(Key::Char('l'), SIZE);
    let clip = take(&mut app, "meeting.revise");
    assert_eq!(clip.call.request["segment_id"], "s2");
    assert_eq!(clip.call.request["action"], "clip");
    assert_eq!(clip.call.request["preview"], true);
    assert_eq!(clip.call.request["revision"], "3");
    let wav = ycoding_client::voice_device::wav(&[100; 14_384], 16000);
    apply(&mut app, media_result(&clip, "s2", 3, "audio/wav", wav));
    assert!(frame(&app).contains("Space play"));
}

#[test]
fn engineering_preview_mixed_speech_is_neither_a_frame_nor_a_clip() {
    let mut page = review_page();
    page["moments"][0]["frame_id"] = json!("frame-x");
    let mut app = review_app(&page, true);
    let original = frame(&app);
    assert!(!original.contains("f frame") && !original.contains("l clip"));
    for key in ['f', 'l'] {
        app.press(Key::Char(key), SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
        assert_eq!(frame(&app), original);
    }
}

#[test]
fn engineering_empty_search_help_and_confirmed_deletion_have_distinct_keyboard_scopes() {
    let mut app = idle();
    app.press(Key::Char('e'), SIZE);
    review(&mut app, &json!({"cards":[]}));
    let empty = frame(&app);
    assert!(empty.contains("No meetings in this view"));
    app.press(Key::Char('/'), SIZE);
    app.press(Key::Paste("😀".repeat(129)), SIZE);
    app.press(Key::Enter, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Escape, SIZE);
    assert_eq!(frame(&app), empty);
    for key in [Key::Char('/'), Key::Paste("  ไม่บังคับ  ".into()), Key::Enter] {
        app.press(key, SIZE);
    }
    let search = take(&mut app, "meeting.review");
    assert_eq!(search.call.request["search"], "ไม่บังคับ");
    reply(
        &mut app,
        search,
        json!({"cards":[review_card("m2","Found")]}),
    );
    app.press(Key::Enter, SIZE);
    review(&mut app, &review_page());
    let saved = frame(&app);
    app.press(Key::Char('?'), SIZE);
    let help = frame(&app);
    assert!(
        help.contains("Review keys") && help.contains("D delete"),
        "{help}"
    );
    app.press(Key::Char('D'), SIZE);
    app.press(Key::Escape, SIZE);
    assert_eq!(frame(&app), saved);
    app.press(Key::Char('D'), SIZE);
    app.press(Key::Repeat(Box::new(Key::Enter)), SIZE);
    app.press(Key::Enter, (27, 10));
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Escape, SIZE);
    assert_eq!(frame(&app), saved);
    app.press(Key::Char('D'), SIZE);
    app.press(Key::Enter, SIZE);
    let delete = take(&mut app, "meeting.revise");
    assert_eq!(
        delete.call.request,
        json!({"query":{},"request_id":delete.call.request["request_id"],"action":"delete","confirmed":true,"meeting_id":"m2","revision":"card-v3"})
    );
    reply(
        &mut app,
        delete,
        json!({"meeting_id":"m2","state":"delete"}),
    );
    review(&mut app, &json!({"cards":[]}));
    assert_eq!(frame(&app), empty);
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_linked_session_reopens_the_exact_finding_by_read_without_replaying_or_losing_drafts()
{
    let mut page = review_page();
    page["conclusions"][0]["work_session"] = json!("ses_work");
    page["conclusions"][0]["work_state"] = json!("completed");
    page["conclusions"][0]["citations"][0]["excerpt"] = json!(
        (0..32)
            .map(|i| format!("assertion {i:02}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let mut app = review_app(&page, true);
    app.press(Key::PageDown, SIZE);
    let before = reader_body(&app, SIZE);
    assert!(before.contains("assertion 12"), "{before}");
    let Next::Chat(work) = key(&mut app, Key::Char('o'), SIZE) else {
        panic!("missing work link")
    };
    app.switch(work);
    assert!(app.draft.text().is_empty());
    app.draft.insert("work draft");
    app.press(Key::Function(6, false), SIZE);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    app.press(Key::Char('e'), SIZE);
    let reopen = take(&mut app, "meeting.review");
    assert_eq!(
        reopen.call.request,
        json!({"query":{},"limit":50,"meeting_id":"m2","finding_id":"scope"})
    );
    reply(&mut app, reopen, page);
    assert_eq!(reader_body(&app, SIZE), before);
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "work draft");
    app.switch("ses_room".into());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_previous_work_requires_reconfirmation_before_a_fresh_draft() {
    let mut page = review_page();
    let item = &mut page["conclusions"][0];
    item["work_session"] = json!("ses_previous");
    item["work_state"] = json!("previous");
    item["finding"]["status"] = json!("unconfirmed");
    item["diff"] = json!("+ earlier_rule()");
    item["verification"] = json!("Shell exit 0");
    let mut app = review_app(&page, true);
    let shown = frame(&app);
    let detail = reader_body(&app, (168, 48));
    assert!(detail.contains("ses_previous"));
    assert!(!detail.contains("earlier_rule") && !detail.contains("Shell exit 0"));
    assert!(
        shown.contains("previous") && shown.contains("y confirm"),
        "{shown}"
    );
    assert!(
        !shown.contains("d draft") && !shown.contains("w start"),
        "{shown}"
    );
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_previous"));
    for press in ['d', 'w'] {
        app.press(Key::Char(press), SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.press(Key::Char('y'), SIZE);
    let confirm = take(&mut app, "meeting.revise");
    assert_eq!(confirm.call.request["action"], "confirm");
    assert_eq!(confirm.call.request["revision"], "finding-v4");
    reply(
        &mut app,
        confirm,
        json!({"meeting_id":"m2","state":"confirm"}),
    );
    app.press(Key::Char('d'), SIZE);
    page["conclusions"][0]["finding"]["status"] = json!("confirmed");
    page["conclusions"][0]["revision"] = json!("finding-v5");
    review(&mut app, &page);
    let shown = frame(&app);
    assert!(
        shown.contains("d draft") && !shown.contains("w start"),
        "{shown}"
    );
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_previous"));
    app.press(Key::Char('w'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('d'), SIZE);
    let draft = take(&mut app, "meeting.revise");
    assert_eq!(
        draft.call.request,
        json!({"request_id":draft.call.request["request_id"],"query":{},"action":"draft","meeting_id":"m2","finding_id":"scope","revision":"finding-v5"})
    );
    reply(
        &mut app,
        draft,
        json!({"meeting_id":"m2","session_id":"ses_fresh","state":"draft"}),
    );
    page["conclusions"][0]["work_session"] = json!("ses_fresh");
    page["conclusions"][0]["work_state"] = json!("draft");
    page["conclusions"][0]["revision"] = json!("finding-v6");
    review(&mut app, &page);
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_fresh"));
    assert!(!frame(&app).contains("ses_previous"));
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_previous_work_refresh_retires_old_receipts_and_current_proof() {
    let mut page = review_page();
    let mut app = review_app(&page, true);
    app.press(Key::Char('d'), SIZE);
    let draft = take(&mut app, "meeting.revise");
    reply(
        &mut app,
        draft,
        json!({"meeting_id":"m2","session_id":"ses_old","state":"draft"}),
    );
    page["conclusions"][0]["work_session"] = json!("ses_old");
    page["conclusions"][0]["work_state"] = json!("draft");
    review(&mut app, &page);
    app.press(Key::Char('w'), SIZE);
    let start = take(&mut app, "meeting.revise");
    assert_eq!(start.call.request["action"], "implement");
    reply(
        &mut app,
        start,
        json!({"meeting_id":"m2","session_id":"ses_old","state":"pending"}),
    );
    let mut completed = page.clone();
    completed["conclusions"][0]["work_state"] = json!("completed");
    completed["conclusions"][0]["diff"] = json!("+    old_contract()");
    completed["conclusions"][0]["verification"] = json!("cargo test contract · exit 1");
    review(&mut app, &completed);
    let prior = reader_body(&app, (168, 48));
    assert!(
        prior.contains("old_contract()") && prior.contains("cargo test contract · exit 1"),
        "{prior}"
    );
    page["conclusions"][0]["work_state"] = json!("previous");
    page["conclusions"][0]["finding"]["status"] = json!("unconfirmed");
    page["conclusions"][0]["revision"] = json!("finding-v6");
    page["conclusions"][0]["acceptance"] = json!("Check a missing or null value");
    app.press(Key::Char('g'), SIZE);
    let read = take(&mut app, "meeting.review");
    assert_eq!(read.call.request["finding_id"], "scope");
    reply(&mut app, read, page);
    for size in [(80, 42), (168, 48)] {
        let shown = reader_body(&app, size);
        for text in [
            "previous",
            "ses_old",
            "Check a missing or null value",
            "y confirm",
        ] {
            assert!(shown.contains(text), "{size:?} missing {text}: {shown}");
        }
        for text in [
            "old_contract()",
            "cargo test contract",
            "Waiting for the linked Session",
            "d draft",
            "w start",
        ] {
            assert!(!shown.contains(text), "{size:?} retained {text}: {shown}");
        }
    }
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_old"));
    assert!(due(&mut app, Instant::now() + Duration::from_secs(30)).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_previous_work_can_supersede_a_draft_before_its_first_refresh() {
    let mut page = review_page();
    let mut app = review_app(&page, true);
    app.press(Key::Char('d'), SIZE);
    let draft = take(&mut app, "meeting.revise");
    reply(
        &mut app,
        draft,
        json!({"meeting_id":"m2","session_id":"ses_old","state":"draft"}),
    );
    let item = &mut page["conclusions"][0];
    item["work_session"] = json!("ses_old");
    item["work_state"] = json!("previous");
    item["finding"]["status"] = json!("unconfirmed");
    item["revision"] = json!("finding-v5");
    item["acceptance"] = json!("Reject an empty field");
    review(&mut app, &page);
    assert!(matches!(key(&mut app,Key::Char('o'),SIZE),Next::Chat(id) if id=="ses_old"));
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('y'), SIZE);
    let confirm = take(&mut app, "meeting.revise");
    assert_eq!(confirm.call.request["action"], "confirm");
    assert_eq!(confirm.call.request["revision"], "finding-v5");
}

#[test]
fn engineering_previous_work_does_not_bypass_citation_or_session_guards() {
    for reason in [
        "stale",
        "blank",
        "missing",
        "changed",
        "unavailable",
        "completed",
    ] {
        let mut page = review_page();
        let item = &mut page["conclusions"][0];
        item["work_state"] = json!("previous");
        item["work_session"] = json!("ses_old");
        match reason {
            "stale" => item["stale_reason"] = json!("Evidence corrected"),
            "blank" => item["acceptance"] = json!("  "),
            "missing" => {
                item["kind"] = json!("impact");
                item["citations"] = json!([]);
            }
            "changed" => item["citations"][0]["issue"] = json!("Revision unavailable"),
            _ => item["work_state"] = json!(reason),
        }
        let mut app = review_app(&page, true);
        let shown = frame(&app);
        assert!(
            !shown.contains("d draft") && !shown.contains("w start"),
            "{reason}: {shown}"
        );
        if reason == "unavailable" {
            assert!(matches!(key(&mut app, Key::Char('o'), SIZE), Next::None));
        }
        for press in ['d', 'w'] {
            app.press(Key::Char(press), SIZE);
            assert!(due(&mut app, Instant::now()).is_none(), "{reason}: {press}");
        }
    }
}

#[test]
fn engineering_acknowledged_work_cannot_be_repeated_against_an_older_projection() {
    let mut app = review_app(&review_page(), true);
    app.press(Key::Char('d'), SIZE);
    let draft = take(&mut app, "meeting.revise");
    reply(
        &mut app,
        draft,
        json!({"state":"draft","meeting_id":"m2","session_id":"ses_expected"}),
    );
    review(&mut app, &review_page());
    let stale = frame(&app);
    assert!(
        !stale.contains("d draft") && stale.contains("refresh"),
        "{stale}"
    );
    app.press(Key::Char('d'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('g'), SIZE);
    let mut page = review_page();
    page["conclusions"][0]["work_session"] = json!("ses_wrong");
    page["conclusions"][0]["work_state"] = json!("draft");
    review(&mut app, &page);
    app.press(Key::Char('w'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Char('g'), SIZE);
    page["conclusions"][0]["work_session"] = json!("ses_expected");
    review(&mut app, &page);
    app.press(Key::Char('w'), SIZE);
    let work = take(&mut app, "meeting.revise");
    reply(
        &mut app,
        work,
        json!({"state":"pending","meeting_id":"m2","session_id":"ses_expected"}),
    );
    review(&mut app, &page);
    app.press(Key::Char('w'), SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
}

#[test]
fn engineering_switch_discards_the_previous_read_and_rejects_an_unrelated_reply() {
    let mut app = review_app(&review_page(), false);
    app.press(Key::Enter, SIZE);
    let old = take(&mut app, "meeting.review");
    app.switch("ses_other".into());
    reply(&mut app, old, review_page());
    assert!(!app.meeting.reviewing());
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Function(6, false), SIZE);
    let snapshot = take(&mut app, "meeting.snapshot");
    reply(&mut app, snapshot, idle_room());
    app.press(Key::Char('e'), SIZE);
    assert_eq!(
        take(&mut app, "meeting.review").call.request,
        json!({"query":{},"limit":50})
    );
}

#[test]
fn engineering_keeps_a_live_room_in_control_and_never_starts_a_second_capture() {
    let mut app = live();
    app.modal = Modal::None;
    app.press(Key::Function(6, false), SIZE);
    let snap = take(&mut app, "meeting.snapshot");
    reply(&mut app, snap, room("listening", 2));
    let next_refresh = refresh_at(&app).unwrap();
    app.press(Key::Char('p'), SIZE);
    assert!(!app.meeting.reviewing());
    assert_eq!(refresh_at(&app), Some(next_refresh));
    app.press(Key::Char('i'), SIZE);
    assert!(!app.meeting.reviewing());
    assert_eq!(refresh_at(&app), Some(next_refresh));
    let target = app.meeting.target().unwrap();
    assert!(change(&mut app, &target, Control::Leave));
    assert_eq!(
        take(&mut app, "meeting.leave").call.request["meeting_id"],
        "meet_1"
    );
}

#[test]
fn engineering_link_tab_conflict_reserves_both_directions_and_shows_the_real_submit_key() {
    for size in [(28, 10), (40, 14), SIZE] {
        for (key, binding) in [(Key::Tab, "tab"), (Key::BackTab, "shift+tab")] {
            let mut app = idle();
            app.capabilities.meeting_model = Some("gemini-4-live".into());
            press(&mut app, Item::Join);
            app.keymap = crate::keymap::Keymap::new(
                &json!({"dialog.select.submit":format!("{binding},ctrl+o,return")}),
            );
            app.press(Key::Paste("abc-defg-hij".into()), size);
            app.press(key.clone(), size);
            assert!(
                due(&mut app, Instant::now()).is_none(),
                "{binding} submitted a room request"
            );
            assert_eq!(app.meeting.audience, Audience::Copilot);
            let text = testing::grid(&view::frame(&app, size)).rows().join("\n");
            assert!(
                text.contains("⌃o join") && !text.contains("tab join"),
                "{text}"
            );
            app.press(Key::Repeat(Box::new(key)), size);
            assert_eq!(app.meeting.audience, Audience::Copilot);
            assert!(due(&mut app, Instant::now()).is_none());
            app.press(Key::Ctrl('o'), size);
            let start = take(&mut app, "meeting.start");
            reply(&mut app, start, room("ready", 1));
            let join = take(&mut app, "meeting.join");
            assert_eq!(join.call.request["mode"], "private");
            assert_eq!(join.call.request["speaking_enabled"], false);
            assert_eq!(app.draft.text(), "private code review");
        }
    }
}

#[test]
fn engineering_link_tab_conflict_does_not_invent_a_submit_fallback() {
    for binding in ["tab,shift+tab", "none"] {
        let mut app = idle();
        app.capabilities.meeting_model = Some("gemini-4-live".into());
        press(&mut app, Item::Join);
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.select.submit":binding}));
        app.press(Key::Paste("abc-defg-hij".into()), SIZE);
        let shown = frame(&app);
        assert!(
            shown.contains("Tab audience") && !shown.contains(" join"),
            "{shown}"
        );
        for key in [Key::Tab, Key::BackTab, Key::Enter] {
            app.press(key, SIZE);
            assert!(due(&mut app, Instant::now()).is_none());
        }
        assert_eq!(app.meeting.audience, Audience::Participant);
        assert_eq!(app.meeting.link.text(), "abc-defg-hij");
        app.press(Key::Escape, SIZE);
        assert!(app.meeting.home());
        assert_eq!(app.draft.text(), "private code review");
    }
}

#[test]
fn engineering_translate_compact_link_keeps_audience_speech_and_submit_visible() {
    for size in [(28, 10), (40, 14)] {
        let mut app = idle();
        let settings = app.settings.snapshot();
        press(&mut app, Item::Join);
        app.press(Key::Paste("abc-defg-hij".into()), size);
        let cursor = view::frame(&app, size).cursor.unwrap();
        for audience in ["Participant", "Private Copilot"] {
            let rendered = view::frame(&app, size);
            let grid = testing::grid(&rendered);
            assert_eq!((grid.width, grid.height), size);
            let text = grid.rows().join("\n");
            for label in [
                "Meet link",
                audience,
                "Speech off",
                "Tab",
                "enter join",
                "abc-defg-hij",
            ] {
                assert!(text.contains(label), "{size:?}: missing {label}\n{text}");
            }
            assert_eq!(rendered.cursor, Some(cursor), "{text}");
            assert!(grid.rows()[usize::from(cursor.1)].contains("abc-defg-hij"));
            app.press(Key::Tab, size);
            assert!(due(&mut app, Instant::now()).is_none());
        }
        assert_eq!(app.meeting.audience, Audience::Participant);
        assert_eq!(app.meeting.link.text(), "abc-defg-hij");
        assert_eq!(app.settings.snapshot(), settings);
        assert_eq!(app.draft.text(), "private code review");
    }
}

#[test]
fn engineering_translate_compact_refusal_keeps_the_remedy_and_link_editable() {
    for size in [(40, 14), (28, 10)] {
        let mut app = idle();
        press(&mut app, Item::Join);
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.select.submit":"ctrl+o"}));
        let link = "https://meet.google.com/abc-defg-hij";
        app.press(Key::Paste(link.into()), size);
        let cursor = view::frame(&app, size).cursor.unwrap();
        app.press(Key::Ctrl('o'), size);
        assert!(due(&mut app, Instant::now()).is_none());
        let rendered = view::frame(&app, size);
        let grid = testing::grid(&rendered);
        let text = grid.rows().join("\n");
        for label in [
            "Live Translate",
            "Copilot",
            "Participant",
            "Speech off",
            "Tab",
            "⌃o join",
        ] {
            assert!(text.contains(label), "{size:?}: missing {label}\n{text}");
        }
        let row = grid
            .rows()
            .iter()
            .position(|line| line.contains("Live Translate"))
            .unwrap();
        let error = testing::rgb(crate::theme::resolve(&app, crate::chrome::ERROR));
        assert!(
            grid.row(row)
                .iter()
                .any(|cell| cell.symbol() == "L" && cell.fg == error)
        );
        assert_eq!(rendered.cursor, Some(cursor), "{text}");
        assert_eq!(app.meeting.link.text(), link);
        app.press(Key::Backspace, size);
        assert_eq!(app.meeting.link.text(), &link[..link.len() - 1]);
        app.press(Key::Char('j'), size);
        app.press(Key::Tab, size);
        let recovered = testing::grid(&view::frame(&app, size)).rows().join("\n");
        assert!(
            recovered.contains("Private Copilot") && !recovered.contains("Live Translate"),
            "{recovered}"
        );
        assert!(due(&mut app, Instant::now()).is_none());
        app.press(Key::Ctrl('o'), size);
        let start = take(&mut app, "meeting.start");
        let mut ready = room("ready", 2);
        ready["live_model"] = json!("gemini-4-live-translate");
        reply(&mut app, start, ready);
        let join = take(&mut app, "meeting.join");
        assert_eq!(join.call.request["meet"], link);
        assert_eq!(join.call.request["mode"], "private");
        assert_eq!(join.call.request["speaking_enabled"], false);
        assert_eq!(app.draft.text(), "private code review");
    }
}

#[test]
fn engineering_translate_refuses_public_join_before_start_without_changing_the_audience() {
    let mut app = idle();
    let settings = app.settings.snapshot();
    join_link(&mut app, "abc-defg-hij");
    assert!(due(&mut app, Instant::now()).is_none());
    let refused = frame(&app);
    assert!(
        refused.contains("Participant") && refused.contains("Live Translate"),
        "{refused}"
    );
    assert!(
        refused.contains("Copilot") && !refused.contains("Delegate"),
        "{refused}"
    );
    assert_eq!(app.meeting.link.text(), "abc-defg-hij");
    app.press(Key::Tab, SIZE);
    assert!(frame(&app).contains("Private Copilot"));
    assert!(due(&mut app, Instant::now()).is_none());
    app.press(Key::Enter, SIZE);
    let start = take(&mut app, "meeting.start");
    assert!(start.call.request.get("capture_source").is_none());
    assert!(start.call.request.get("live_provider").is_none());
    assert!(start.call.request.get("live_model").is_none());
    let mut ready = room("ready", 2);
    ready["live_model"] = json!("gemini-4-live-translate");
    reply(&mut app, start, ready);
    let join = take(&mut app, "meeting.join");
    assert_eq!(join.call.request["mode"], "private");
    assert_eq!(join.call.request["speaking_enabled"], false);
    assert_eq!(
        join.call.request["meet"],
        "https://meet.google.com/abc-defg-hij"
    );
    assert_eq!(app.settings.snapshot(), settings);
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_translate_rechecks_the_prepared_route_and_keeps_tab_capture_separate() {
    let mut app = idle();
    app.capabilities.meeting_model = Some("gemini-4-live".into());
    join_link(&mut app, "abc-defg-hij");
    let start = take(&mut app, "meeting.start");
    let mut ready = room("ready", 1);
    ready["live_model"] = json!("gemini-4-live-translate");
    reply(&mut app, start, ready);
    assert!(due(&mut app, Instant::now()).is_none());
    assert!(app.meeting.joining.is_none());
    assert!(frame(&app).contains("Live Translate"));
    assert!(super::capture(&mut app, "meet-tab", false, Some("abc-defg-hij")).is_err());
    assert!(due(&mut app, Instant::now()).is_none());
    super::capture(&mut app, "meet-tab", false, None).unwrap();
    let share = take(&mut app, "meeting.control");
    assert_eq!(share.call.request["capture_source"], "meet-tab");
    assert!(share.call.request.get("mode").is_none());
    assert!(share.call.request.get("meet").is_none());
}

fn media_page() -> Value {
    let mut page = review_page();
    let speech = &mut page["moments"][0];
    speech["track"] = json!("remote");
    let mut slide = speech.clone();
    slide["segment"]["source"] = json!("ocr");
    slide["segment"]["id"] = json!("slide");
    slide["segment"]["text"] = json!("data_date optional");
    slide["track"] = json!("screen");
    slide["frame_id"] = json!("image");
    slide["sequence"] = json!(1);
    slide["revision"] = json!(5);
    slide["evidence_id"] = json!("slide-A");
    page["moments"].as_array_mut().unwrap().insert(0, slide);
    page["conclusions"][0]["finding"]["segment_ids"] = json!(["slide", "s2"]);
    page
}

#[test]
fn engineering_preview_pins_one_selected_revision_and_escape_cancels_only_the_read() {
    let mut app = review_app(&media_page(), true);
    let before = reader_body(&app, SIZE);
    assert!(!before.contains("l clip"));
    for key in [Key::Char('l'), Key::Repeat(Box::new(Key::Char('f')))] {
        app.press(key, SIZE);
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.press(Key::Char('f'), SIZE);
    let fetch = take(&mut app, "meeting.revise");
    assert_eq!(
        fetch.call.request,
        json!({"query":{},"request_id":fetch.call.request["request_id"],
        "preview":true,"meeting_id":"m2","session_id":"ses_room","segment_id":"slide","revision":"5","action":"frame"})
    );
    assert!(frame(&app).contains("Esc cancel"));
    app.press(Key::Char('f'), SIZE);
    app.press(Key::Escape, SIZE);
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(reader_body(&app, SIZE), before);
    reply(
        &mut app,
        fetch,
        json!({"meeting_id":"m2","state":"available","artifact":"never-show-this"}),
    );
    assert_eq!(reader_body(&app, SIZE), before);
    app.press(Key::Down, SIZE);
    app.press(Key::Char('l'), SIZE);
    let fetch = take(&mut app, "meeting.revise");
    assert_eq!(fetch.call.request["segment_id"], "s2");
    assert_eq!(fetch.call.request["revision"], "3");
    assert_eq!(fetch.call.request["preview"], true);
    app.press(Key::Up, SIZE);
    assert_eq!(reader_body(&app, SIZE), before);
    assert!(due(&mut app, Instant::now()).is_none());
    assert_eq!(app.draft.text(), "private code review");
}

#[compio::test]
async fn engineering_preview_legacy_handle_is_not_a_preview_or_a_reason_to_block_text() {
    let mut app = review_app(&media_page(), true);
    let (client, mut peer) = testing::peer().await;
    app.press(Key::Char('f'), SIZE);
    let job = take(&mut app, "meeting.revise");
    let (result, (op, body)) = futures_util::join!(job.perform(&client), peer.answer(json!({
        "meeting_id":"m2","state":"available","artifact":"yminutes://hidden/package/screenshots/image.png"
    })));
    assert_eq!(op, "meeting.revise");
    assert_eq!(body["preview"], true);
    apply(&mut app, result);
    client.shutdown().await.unwrap();
    let rendered = reader_body(&app, (168, 48));
    assert!(
        !rendered.contains("yminutes://") && !rendered.contains("hidden"),
        "{rendered}"
    );
    assert!(
        rendered.contains("preview") && rendered.contains("YMinutes"),
        "{rendered}"
    );
    app.press(Key::Down, SIZE);
    app.press(Key::Char('c'), SIZE);
    assert!(frame(&app).contains("Correct evidence"));
    assert!(due(&mut app, Instant::now()).is_none());
}

#[compio::test]
async fn engineering_preview_navigation_drops_the_in_flight_call_even_if_the_peer_never_replies() {
    let mut app = review_app(&media_page(), true);
    let (client, mut peer) = testing::peer().await;
    app.press(Key::Char('f'), SIZE);
    let job = take(&mut app, "meeting.revise");
    let outcome = compio::time::timeout(Duration::from_secs(5), async {
        let (result, ()) = futures_util::join!(job.perform(&client), async {
            let (name, _) = peer.ignore().await;
            assert_eq!(name, "meeting.revise");
            app.press(Key::Escape, SIZE);
        });
        result
    })
    .await;
    client.shutdown().await.unwrap();
    let result = outcome.expect("Esc must stop waiting for the transfer");
    assert!(result.result.is_err());
    apply(&mut app, result);
    assert!(frame(&app).contains("Keep data_date optional"));
    assert!(due(&mut app, Instant::now()).is_none());
}

fn media_result(job: &Job, segment: &str, revision: u64, mime: &str, data: Vec<u8>) -> Outcome {
    use ycoding_client::Domain;
    let digest = ring::digest::digest(&ring::digest::SHA256, &data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let Domain::Object(mut fields) = wire::encode(json!({
        "segment_id":segment,"revision":revision,"mime":mime,"size_bytes":data.len(),"sha256":digest
    })) else {
        unreachable!()
    };
    fields.push(("data".encode_utf16().collect(), Domain::Bytes(data)));
    let Domain::Object(mut result) = wire::encode(json!({"state":"available","meeting_id":"m2",
        "artifact":"yminutes://hidden/private/package/never-disclose"}))
    else {
        unreachable!()
    };
    result.push(("preview".encode_utf16().collect(), Domain::Object(fields)));
    let name = &OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == job.call.operation)
        .unwrap()
        .result_type;
    let bytes = domain_json::encode(
        name,
        &Domain::Object(result),
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap();
    job.preview_outcome(domain_json::decode(name, &bytes).unwrap())
}

#[test]
fn engineering_preview_draws_only_verified_pixels_inside_the_selected_pane_and_retires_them() {
    use crate::graphics::{
        Picture,
        decode::tests::{png_bytes, solid},
    };
    let mut app = review_app(&media_page(), true);
    let before = reader_body(&app, SIZE);
    let bytes = png_bytes(&solid(640, 360, [63, 88, 51, 255]));
    app.press(Key::Char('f'), SIZE);
    let job = take(&mut app, "meeting.revise");
    apply(
        &mut app,
        media_result(&job, "slide", 5, "image/png", bytes.clone()),
    );
    for size in [(28, 10), (40, 14), SIZE, (113, 30), (114, 30), (168, 48)] {
        let (x, y, width, height) = crate::dialog::page_geometry(size);
        let rendered = view::frame(&app, size);
        let text = testing::grid(&rendered).rows().join("\n");
        assert!(
            text.contains("PNG") && text.contains("640×360") && text.contains("r5"),
            "{text}"
        );
        assert!(!text.contains("never-disclose") && !text.contains("yminutes://"));
        let wide = crate::dialog::pane(size).is_some();
        if wide {
            assert!(text.contains("src/api.json:2–5"), "{text}");
        }
        let mut count = 0;
        for (row, line) in rendered.lines.iter().enumerate() {
            for slice in &line.images {
                let Picture::Ready(image) = &slice.picture else {
                    panic!("local frame expected")
                };
                assert!(image.bytes() == bytes);
                assert!((y + 3..y + height - 1).contains(&row));
                assert!(usize::from(slice.col) > x + if wide { width * 4 / 10 } else { 0 });
                assert!(usize::from(slice.col + slice.cols) < x + width);
                count += 1;
            }
        }
        assert!(count > 0, "{size:?}: {text}");
        assert!(due(&mut app, Instant::now()).is_none());
    }
    app.apply_settings(crate::settings::Settings::with(
        json!({"terminal":{"graphics":"text"}}),
    ));
    let fallback = view::frame(&app, SIZE);
    assert!(fallback.lines.iter().all(|line| line.images.is_empty()));
    let text = testing::grid(&fallback).rows().join("\n");
    assert!(
        text.contains("data_date optional") && text.contains("Text mode"),
        "{text}"
    );
    let scope = crate::graphics::SCOPE.load(std::sync::atomic::Ordering::Relaxed);
    app.press(Key::Escape, SIZE);
    assert!(crate::graphics::SCOPE.load(std::sync::atomic::Ordering::Relaxed) > scope);
    assert_eq!(reader_body(&app, SIZE), before);
    assert!(app.pictures.take_wanted().is_empty());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_preview_clip_is_silent_until_space_and_dismissed_on_navigation_or_disconnect() {
    let mut app = review_app(&media_page(), true);
    app.press(Key::Down, SIZE);
    let wav = ycoding_client::voice_device::wav(&[100; 8000], 16000);
    for exit in [Key::Escape, Key::Up] {
        app.press(Key::Char('l'), SIZE);
        let job = take(&mut app, "meeting.revise");
        apply(
            &mut app,
            media_result(&job, "s2", 3, "audio/wav", wav.clone()),
        );
        let ready = frame(&app);
        assert!(
            ready.contains("Space play") && ready.contains("0.5 s") && ready.contains("r3"),
            "{ready}"
        );
        for key in [
            Key::Enter,
            Key::Repeat(Box::new(Key::Char(' '))),
            Key::Char('l'),
            Key::Char('w'),
        ] {
            app.press(key, SIZE);
            assert_eq!(frame(&app), ready);
            assert!(due(&mut app, Instant::now()).is_none());
        }
        app.press(Key::Char(' '), SIZE);
        assert!(frame(&app).contains("Playback unavailable"));
        app.press(exit, SIZE);
        assert!(!frame(&app).contains("Space play"));
    }
    app.press(Key::Down, SIZE);
    app.press(Key::Char('l'), SIZE);
    let job = take(&mut app, "meeting.revise");
    apply(&mut app, media_result(&job, "s2", 3, "audio/wav", wav));
    app.meeting.disconnected();
    assert!(!frame(&app).contains("Space play"));
    assert!(!app.voice.is_active());
    assert_eq!(app.draft.text(), "private code review");
}

#[test]
fn engineering_preview_discards_a_stale_or_invalid_reply_without_blocking_a_text_read() {
    let mut app = review_app(&media_page(), true);
    app.press(Key::Down, SIZE);
    let wav = ycoding_client::voice_device::wav(&[3; 100], 16000);
    for (id, revision, bytes) in [
        ("wrong", 3, wav.clone()),
        ("s2", 2, wav.clone()),
        ("s2", 3, wav[..32].to_vec()),
    ] {
        app.press(Key::Char('l'), SIZE);
        let job = take(&mut app, "meeting.revise");
        apply(
            &mut app,
            media_result(&job, id, revision, "audio/wav", bytes),
        );
        assert!(!frame(&app).contains("Space play"));
        app.press(Key::Char('c'), SIZE);
        assert!(frame(&app).contains("Correct evidence"));
        app.press(Key::Escape, SIZE);
    }
    app.press(Key::Char('l'), SIZE);
    let job = take(&mut app, "meeting.revise");
    let result = media_result(&job, "s2", 3, "audio/wav", wav);
    app.epoch = "other-source".into();
    apply(&mut app, result);
    assert!(!frame(&app).contains("Space play"));
    assert!(due(&mut app, Instant::now()).is_none());
}
