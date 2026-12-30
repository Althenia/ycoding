use super::*;
use crate::launch::Selection;
use crate::services::Response;
use ycoding_client::Location;

const SIZES: [(usize, usize); 2] = [(80, 24), (140, 42)];

fn app() -> App {
    let mut app = App::new(
        Location {
            directory: "/tmp/ycoding/controls".into(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.online = true;
    app.fresh = true;
    app.draft.insert("half-written prompt");
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    let Modal::Service(dialog) = &app.modal else {
        return String::new();
    };
    crate::services::panel(app, dialog, size)
        .lines
        .iter()
        .map(|line| line.text.trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(app: &mut App, key: Key) -> Next {
    crate::services::key(app, key, SIZES[0])
}

fn move_to(app: &mut App, label: &str) {
    for _ in 0..40 {
        if screen(app, SIZES[0]).contains(&format!("› {label}")) {
            return;
        }
        press(app, Key::Down);
    }
    panic!("{label} is not reachable:\n{}", screen(app, SIZES[0]));
}

fn jobs(next: Next) -> Vec<Job> {
    let Next::Requests(requests) = next else {
        return Vec::new();
    };
    requests
        .into_iter()
        .filter_map(|request| match request {
            Request::Controls(job) => Some(job),
            _ => None,
        })
        .collect()
}

fn answer(app: &mut App, job: &Job, result: Result<Value, String>) -> Option<Request> {
    crate::services::settle(app, Response::Controls(job.serial, job.topic, result))
}

fn shows(app: &App, size: (usize, usize), texts: &[&str]) {
    let shown = screen(app, size);
    for text in texts {
        assert!(shown.contains(text), "{size:?} {text}:\n{shown}");
    }
}

#[test]
fn meeting_defaults_persist_reopen_and_restore() {
    for size in SIZES {
        let mut app = app();
        open(&mut app, Start::Meetings);
        shows(
            &app,
            size,
            &[
                "Meeting defaults",
                "Meet tab",
                "Off",
                "As recorded",
                "On",
                "Past meeting recaps",
            ],
        );
        for label in [
            "Audio source",
            "Include my microphone",
            "Transcript language",
            "Follow latest speech",
        ] {
            move_to(&mut app, label);
            press(&mut app, Key::Enter);
        }
        press(&mut app, Key::Escape);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "half-written prompt");
        assert!(!follow_transcript(&app));
        open(&mut app, Start::Meetings);
        shows(&app, size, &["System audio", "English"]);
        assert_eq!(capture_defaults(&app), ("system-audio", true));
        assert_eq!(transcript_language(&app), Some("en"));
        move_to(&mut app, "Restore defaults");
        press(&mut app, Key::Enter);
        assert!(follow_transcript(&app));
        open(&mut app, Start::Meetings);
        shows(&app, size, &["Meet tab", "As recorded"]);
    }
}

#[test]
fn meeting_recaps_cover_empty_failed_retried_and_opened() {
    let mut app = app();
    open(&mut app, Start::Meetings);
    move_to(&mut app, "Past meeting recaps");
    let listed = jobs(press(&mut app, Key::Enter));
    assert_eq!(listed[0].operation, "meeting.list");
    answer(&mut app, &listed[0], Err("meeting.list timed out".into()));
    for size in SIZES {
        shows(
            &app,
            size,
            &["Could not read meetings: meeting.list timed out"],
        );
    }
    let retried = jobs(press(&mut app, Key::Char('r')));
    answer(&mut app, &listed[0], Ok(json!([])));
    shows(&app, SIZES[0], &["Reading meetings…"]);
    answer(&mut app, &retried[0], Ok(json!([])));
    shows(&app, SIZES[0], &["No meetings recorded here yet."]);
    let again = jobs(press(&mut app, Key::Char('r')));
    answer(
        &mut app,
        &again[0],
        Ok(json!([{"meeting_id":"mtg_1","title":"Design review","status":"ended"}])),
    );
    let opened = jobs(press(&mut app, Key::Enter));
    assert_eq!(opened[0].operation, "meeting.intelligence");
    assert_eq!(opened[0].input["meeting_id"], "mtg_1");
    answer(
        &mut app,
        &opened[0],
        Ok(
            json!({"meeting_id":"mtg_1","summary":"Ship the parser","findings":[{"text":"Tests missing"}]}),
        ),
    );
    for size in SIZES {
        shows(
            &app,
            size,
            &["Design review", "Ship the parser", "Tests missing"],
        );
    }
    press(&mut app, Key::Escape);
    shows(&app, SIZES[0], &["Meeting recaps"]);
    press(&mut app, Key::Escape);
    shows(&app, SIZES[0], &["Meeting defaults"]);
}

#[test]
fn meeting_recaps_open_engineering_only_for_the_requested_meeting_and_keep_the_page() {
    for received in ["mtg_1", "wrong"] {
        let mut app = app();
        let listed = jobs(open(&mut app, Start::Recaps));
        answer(
            &mut app,
            &listed[0],
            Ok(json!([{"meeting_id":"mtg_1","title":"Review","status":"ended"}])),
        );
        let opened = jobs(press(&mut app, Key::Enter));
        answer(
            &mut app,
            &opened[0],
            Ok(json!({"meeting_id":received,"summary":"Retained result"})),
        );
        let before = screen(&app, SIZES[0]);
        assert_eq!(
            before.contains("E Engineering"),
            received == "mtg_1",
            "{before}"
        );
        assert_eq!(
            before.contains("Retained result"),
            received == "mtg_1",
            "{before}"
        );
        app.press(Key::Char('E'), SIZES[0]);
        assert_eq!(matches!(app.modal, Modal::Meeting), received == "mtg_1");
        if received == "mtg_1" {
            app.press(Key::Escape, SIZES[0]);
        }
        assert_eq!(screen(&app, SIZES[0]), before);
        assert_eq!(app.draft.text(), "half-written prompt");
    }
}

#[test]
fn machine_page_reports_real_status_loss_and_sends_revoke_to_the_browser() {
    for size in SIZES {
        let mut app = app();
        app.services.backend = Some(backend::MANAGED.into());
        open(&mut app, Start::Machine);
        shows(
            &app,
            size,
            &["Machine & pairing", "Connected", "Unknown", "Reading…"],
        );
        crate::services::settle(
            &mut app,
            Response::Remote(
                0,
                None,
                Ok(
                    json!({"state":"on","device":{"deviceID":"dev_1","name":"Laptop","relayOrigin":"https://relay.example"}}),
                ),
            ),
        );
        shows(
            &app,
            size,
            &["Remote access", "on", "Signed-in browser only"],
        );
        move_to(&mut app, "Revoke this device");
        assert!(matches!(
            press(&mut app, Key::Enter),
            Next::Browse(url) if url == "https://relay.example/remote/settings#screen/63"
        ));
        move_to(&mut app, "Remote access");
        assert!(matches!(
            press(&mut app, Key::Enter),
            Next::Requests(requests) if matches!(requests[..], [Request::Remote(_, Some(false))])
        ));
        app.online = false;
        let shown = screen(&app, size);
        assert!(shown.contains("Disconnected from the runtime"), "{shown}");
        assert!(
            !shown.contains("dev_1") && !shown.contains("Laptop"),
            "{shown}"
        );
        app.online = true;
        shows(&app, size, &["Connected", "Pair a device"]);
    }
}

#[test]
fn start_page_saves_a_machine_without_credentials_and_forgets_it() {
    for size in SIZES {
        let mut app = app();
        open(&mut app, Start::Source);
        shows(
            &app,
            size,
            &[
                "Start YCoding",
                "Where are you working?",
                "Managed local backend",
                "Dedicated local runtime",
                "Chosen",
                "No saved machines.",
            ],
        );
        press(&mut app, Key::Char('a'));
        press(&mut app, Key::Paste("https://me:secret@box.example".into()));
        press(&mut app, Key::Enter);
        let shown = screen(&app, size);
        assert!(shown.contains("without a user, password"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
        press(&mut app, Key::Paste("https://box.example:4096".into()));
        press(&mut app, Key::Enter);
        assert_eq!(
            backend::saved(&app.settings),
            Choice::Machine("https://box.example:4096".into())
        );
        assert!(!app.settings.snapshot().to_string().contains("secret"));
        press(&mut app, Key::Char('a'));
        press(&mut app, Key::Paste("https://box.example:4096/".into()));
        press(&mut app, Key::Enter);
        assert_eq!(backend::machines(&app.settings).len(), 1);
        move_to(&mut app, "https://box.example:4096");
        press(&mut app, Key::Char('d'));
        assert!(backend::machines(&app.settings).is_empty());
        assert_eq!(backend::saved(&app.settings), Choice::Managed);
        move_to(&mut app, "Dedicated local runtime");
        press(&mut app, Key::Enter);
        assert_eq!(backend::saved(&app.settings), Choice::Private);
        press(&mut app, Key::Escape);
        assert_eq!(app.draft.text(), "half-written prompt");
    }
}

#[test]
fn privacy_reads_real_grants_and_revokes_only_the_confirmed_decision() {
    for size in SIZES {
        let mut app = app();
        app.id = Some("ses_controls".into());
        let Next::Requests(requests) = open(&mut app, Start::Privacy) else {
            panic!("privacy reads");
        };
        let reads = jobs(Next::Requests(requests));
        assert_eq!(
            reads.iter().map(|job| job.operation).collect::<Vec<_>>(),
            ["session.interaction.capabilities", "permission.saved.list"]
        );
        answer(
            &mut app,
            &reads[0],
            Ok(
                json!({"data":{"machine":"studio","capabilities":{"accessibility":"missing","screenRecording":"granted","helperAttended":"unknown","extensionAttended":"unsupported"}}}),
            ),
        );
        answer(
            &mut app,
            &reads[1],
            Ok(
                json!({"data":{"items":[{"id":"psv_1","projectID":"prj_a","action":"shell","resource":"git *"}]}}),
            ),
        );
        shows(
            &app,
            size,
            &["Privacy & permissions", "Open Accessibility settings"],
        );
        assert!(!screen(&app, size).contains("Open Screen Recording settings"));
        assert!(matches!(
            press(&mut app, Key::Enter),
            Next::Browse(url) if url.ends_with("Privacy_Accessibility")
        ));
        move_to(&mut app, "shell git *");
        shows(&app, size, &["Project prj_a"]);
        assert!(jobs(press(&mut app, Key::Char('x'))).is_empty());
        shows(&app, size, &["Press x again to revoke"]);
        let removed = jobs(press(&mut app, Key::Char('x')));
        assert_eq!(removed[0].operation, "permission.saved.remove");
        assert_eq!(removed[0].input, json!({"params":{"id":"psv_1"}}));
        assert!(jobs(press(&mut app, Key::Char('x'))).is_empty());
        let reload = answer(&mut app, &removed[0], Ok(Value::Null));
        let Some(Request::Controls(reload)) = reload else {
            panic!("the list is read again");
        };
        answer(&mut app, &reload, Ok(json!({"data":{"items":[]}})));
        shows(&app, size, &["No saved decisions for this project."]);
        let rechecked = jobs(focused(&mut app));
        assert_eq!(rechecked[0].operation, "session.interaction.capabilities");
        app.online = false;
        let shown = screen(&app, size);
        assert!(shown.contains("Nothing cached is shown"), "{shown}");
        assert!(!shown.contains("studio"), "{shown}");
    }
}

#[test]
fn privacy_without_a_session_or_on_another_machine_stays_honest() {
    let mut app = app();
    open(&mut app, Start::Privacy);
    shows(
        &app,
        SIZES[1],
        &["open a Session to read grants", "Round trip", "unknown"],
    );
    app.id = Some("ses_controls".into());
    app.remote_runtime = true;
    let Next::Requests(requests) = open(&mut app, Start::Privacy) else {
        panic!("privacy reads");
    };
    let reads = jobs(Next::Requests(requests));
    answer(
        &mut app,
        &reads[0],
        Ok(json!({"data":{"machine":"studio","capabilities":{"accessibility":"missing"}}})),
    );
    answer(
        &mut app,
        &reads[1],
        Err("permission.saved.list timed out".into()),
    );
    let shown = screen(&app, SIZES[1]);
    assert!(shown.contains("Privacy & Security on studio"), "{shown}");
    assert!(!shown.contains("Open Accessibility settings"), "{shown}");
    assert!(shown.contains("Saved decisions unknown"), "{shown}");
}

#[test]
fn every_page_is_reachable_from_the_palette_and_settings() {
    for (command, search, title) in [
        (
            crate::palette::Command::MeetingDefaults,
            "meeting defaults",
            "Meeting defaults",
        ),
        (
            crate::palette::Command::MachinePairing,
            "machine & pairing",
            "Machine & pairing",
        ),
        (
            crate::palette::Command::Privacy,
            "privacy",
            "Privacy & permissions",
        ),
        (
            crate::palette::Command::StartSource,
            "start ycoding",
            "Start YCoding",
        ),
    ] {
        let mut direct = app();
        crate::services::open(&mut direct, command);
        shows(&direct, SIZES[0], &[title]);
        let mut searched = app();
        crate::services::open(&mut searched, crate::palette::Command::Settings);
        for character in search.chars() {
            press(&mut searched, Key::Char(character));
        }
        press(&mut searched, Key::Enter);
        shows(&searched, SIZES[0], &[title]);
    }
}

#[test]
fn workspace_page_labels_defaults_apart_from_this_session_and_writes_through_the_runtime() {
    let mut app = app();
    let loaded = jobs(open_page(&mut app, crate::pages::PageId::Workspace));
    assert_eq!(loaded[0].operation, "autonomyDefaults.get");
    assert_eq!(loaded[0].input, json!({"query":{"includeExecution":true}}));
    answer(
        &mut app,
        &loaded[0],
        Ok(
            json!({"data":{"permissions":"manual","guardrails":"manual","answers":"manual","execution":"sandboxed"}}),
        ),
    );
    shows(
        &app,
        SIZES[1],
        &[
            "Session defaults",
            "This Session",
            "Tool calls",
            "Grouped",
            "Collapse long pastes",
            "Collapsed",
        ],
    );
    move_to(&mut app, "Sandbox");
    assert!(jobs(press(&mut app, Key::Enter)).is_empty());
    shows(&app, SIZES[0], &["Press enter again"]);
    let saved = jobs(press(&mut app, Key::Enter));
    assert_eq!(saved[0].operation, "autonomyDefaults.set");
    assert_eq!(
        saved[0].input,
        json!({"payload":{"execution":"full_access"}})
    );
    let again = answer(&mut app, &saved[0], Ok(json!({})));
    assert!(
        matches!(again, Some(Request::Controls(job)) if job.operation == "autonomyDefaults.get")
    );
    press(&mut app, Key::Escape);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "half-written prompt");
}

#[test]
fn notification_header_and_delivery_follow_the_saved_choices() {
    let mut app = app();
    app.transcript.info = json!({"title": "Private Session title"});
    let saved = json!({
        "enabled": false, "needs_input": true, "task_complete": false, "task_failed": true,
        "sound": false, "cue": "felt", "notifications": true, "show_session_title": false
    });
    app.settings.update(&["attention"], saved.clone()).unwrap();
    open_page(&mut app, crate::pages::PageId::Notifications);
    for size in [(99, 42), (100, 42), SIZES[1]] {
        let shown = screen(&app, size);
        let mut lines = shown.lines();
        let header = lines.find(|line| line.contains("Notifications")).unwrap();
        assert!(
            header.contains("Reset") && header.ends_with("esc"),
            "{shown}"
        );
        assert_eq!(shown.matches("Reset").count(), 1, "{shown}");
        for (label, value) in [
            ("› Attention alerts", "[ ]"),
            ("Needs your input", "[✓]"),
            ("Task complete", "[ ]"),
            ("Task failed", "[✓]"),
            ("Attention sound", "[ ]"),
            ("Audio cue", "Felt"),
            ("System alerts", "[✓]"),
            ("Notification content", "Status only"),
            ("Voice & audio", "›"),
            ("Notifications inbox", "›"),
        ] {
            let line = lines
                .find(|line| line.contains(label) && line.ends_with(value))
                .unwrap_or_else(|| panic!("{size:?} {label}: {shown}"));
            assert_eq!(
                crate::terminal::cell_width(line),
                crate::terminal::cell_width(header),
                "{line}"
            );
        }
        assert!(shown.contains("lock screen"), "{shown}");
    }
    press(&mut app, Key::Up);
    shows(&app, SIZES[0], &["› Reset", "esc"]);
    press(&mut app, Key::Down);
    shows(&app, SIZES[0], &["› Attention alerts"]);
    move_to(&mut app, "Notification content");
    shows(&app, SIZES[0], &["Status only", "lock screen"]);
    assert_eq!(app.settings.attention(), &saved);
    press(&mut app, Key::Enter);
    let shown = screen(&app, SIZES[0]);
    assert!(
        shown
            .lines()
            .any(|line| line.contains("› Notification content") && line.ends_with("Include text"))
            && shown.contains("lock screen"),
        "{shown}"
    );
    assert!(!shown.contains("Private Session title"), "{shown}");
    move_to(&mut app, "Notifications inbox");
    assert!(matches!(
        press(&mut app, Key::Enter),
        Next::Command(Command::Reviews)
    ));
    assert_eq!(app.draft.text(), "half-written prompt");
}

#[test]
fn only_the_visible_notification_reset_accepts_a_header_click() {
    for size in SIZES {
        let mut app = app();
        let saved = json!({"attention": {"sound": false, "cue": "glass", "volume": 0.2}, "animations": false});
        app.settings = crate::settings::Settings::with(saved.clone());
        open_page(&mut app, PageId::Notifications);
        let Modal::Service(dialog) = &app.modal else {
            panic!("notification page");
        };
        let panel = crate::services::panel(&app, dialog, size);
        let (left, _) = panel.lines[1].text.split_once("Reset").unwrap();
        let col = panel.x + crate::terminal::cell_width(left);
        let row = panel.y + 1;
        let click =
            |app: &mut App, col, row| crate::services::key(app, Key::Click { col, row }, size);
        click(&mut app, col + "Reset".len(), row);
        click(&mut app, col, row + 1);
        if !pages::split(size) {
            crate::services::key(&mut app, Key::Tab, size);
            assert!(!screen(&app, size).contains("Reset"));
            click(&mut app, col, row);
        }
        open_page(&mut app, PageId::Appearance);
        assert!(!screen(&app, size).lines().nth(1).unwrap().contains("Reset"));
        click(&mut app, col, row);
        assert_eq!(app.settings.snapshot(), saved);
        open_page(&mut app, PageId::Notifications);
        click(&mut app, col, row);
        assert_eq!(app.settings.attention()["sound"], true);
        assert_eq!(app.settings.attention()["cue"], "event");
        assert_eq!(app.settings.attention()["volume"], 0.2);
        assert!(!app.settings.animations());
        shows(&app, size, &["Notifications", "Attention alerts"]);
    }
}

#[test]
fn notification_switches_cue_and_content_are_independent_and_reset_only_alerts() {
    let mut app = app();
    app.settings
        .update(&["attention", "volume"], json!(0.2))
        .unwrap();
    app.settings
        .update(&["attention", "coordination"], json!({"scope":"selected"}))
        .unwrap();
    crate::services::open(&mut app, crate::palette::Command::Settings);
    for character in "workspace settings".chars() {
        press(&mut app, Key::Char(character));
    }
    for key in [Key::Enter, Key::Tab, Key::Down, Key::Enter] {
        press(&mut app, key);
    }
    shows(&app, SIZES[0], &["Attention alerts"]);
    let switches = [
        ("Needs your input", "needs_input"),
        ("Task complete", "task_complete"),
        ("Task failed", "task_failed"),
        ("Attention sound", "sound"),
        ("System alerts", "notifications"),
        ("Attention alerts", "enabled"),
    ];
    for (label, key) in switches {
        move_to(&mut app, label);
        for size in SIZES {
            assert!(
                screen(&app, size)
                    .lines()
                    .any(|line| line.contains(label) && line.contains("[✓]")),
                "{label}: {}",
                screen(&app, size)
            );
        }
        press(&mut app, Key::Enter);
        assert_eq!(app.settings.attention()[key], false, "{label}");
    }
    move_to(&mut app, "Audio cue");
    shows(&app, SIZES[0], &["Event"]);
    for name in ["Glass", "Felt", "Event", "Glass"] {
        press(&mut app, Key::Enter);
        shows(&app, SIZES[0], &[name]);
        assert_eq!(app.settings.attention()["cue"], name.to_lowercase());
    }
    move_to(&mut app, "Notification content");
    shows(&app, SIZES[0], &["Status only"]);
    press(&mut app, Key::Enter);
    assert_eq!(app.settings.attention()["show_session_title"], true);
    press(&mut app, Key::Escape);
    open_page(&mut app, crate::pages::PageId::Notifications);
    for (label, _) in switches {
        move_to(&mut app, label);
        assert!(
            screen(&app, SIZES[0])
                .lines()
                .any(|line| line.contains(label) && line.contains("[ ]"))
        );
    }
    move_to(&mut app, "Notification content");
    for size in SIZES {
        shows(&app, size, &["Include text"]);
    }
    move_to(&mut app, "Reset");
    press(&mut app, Key::Enter);
    let values = app.settings.attention();
    for (_, key) in switches {
        assert_eq!(values[key], true, "{key}");
    }
    assert_eq!(values["show_session_title"], false);
    assert_eq!(values["cue"], "event");
    assert_eq!(values["volume"], 0.2);
    assert_eq!(values["coordination"]["scope"], "selected");
    assert_eq!(app.draft.text(), "half-written prompt");
}

#[test]
fn a_rejected_notification_save_keeps_the_old_choice_and_says_why() {
    let mut app = app();
    app.settings = crate::settings::Settings::read(Some(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .join("unwritable"),
    ));
    open_page(&mut app, crate::pages::PageId::Notifications);
    move_to(&mut app, "Notification content");
    press(&mut app, Key::Enter);
    shows(&app, SIZES[1], &["Could not save", "Status only"]);
    assert_ne!(app.settings.attention()["show_session_title"], true);
}

#[test]
fn appearance_switches_persist_and_reset() {
    let mut app = app();
    open_page(&mut app, crate::pages::PageId::Appearance);
    move_to(&mut app, "Motion");
    press(&mut app, Key::Enter);
    assert!(!app.settings.animations());
    move_to(&mut app, "Reset appearance");
    press(&mut app, Key::Enter);
    assert!(app.settings.animations());
}

#[test]
fn plugin_and_mcp_switches_read_and_write_through_the_runtime() {
    let mut app = app();
    let loaded = jobs(open_page(&mut app, crate::pages::PageId::Integrations));
    assert_eq!(loaded[0].operation, "integration.switches.get");
    assert_eq!(loaded[0].scope, ycoding_client::Scope::Global);
    answer(
        &mut app,
        &loaded[0],
        Ok(json!({"data":{"plugins":true,"mcpServers":false}})),
    );
    move_to(&mut app, "Plugins");
    let saved = jobs(press(&mut app, Key::Enter));
    assert_eq!(saved[0].operation, "integration.switches.set");
    assert_eq!(saved[0].scope, ycoding_client::Scope::Global);
    assert_eq!(saved[0].input, json!({"payload":{"plugins":false}}));
}

#[test]
fn compact_density_is_stored_and_takes_effect_at_once() {
    let mut app = app();
    open_page(&mut app, crate::pages::PageId::Appearance);
    move_to(&mut app, "Density");
    press(&mut app, Key::Enter);
    assert!(app.settings.compact());
    shows(&app, SIZES[1], &["Compact"]);
}

#[test]
fn agents_page_names_the_agent_that_will_answer_before_the_session_records_one() {
    let mut app = app();
    app.id = Some("ses_controls".into());
    app.preferred_agents
        .insert(app.id.clone(), "reviewer".into());
    open_page(&mut app, crate::pages::PageId::Agents);
    shows(&app, SIZES[0], &["This Session", "reviewer"]);
}

#[test]
fn app_diagnostics_opens_machine_status_and_privacy_from_related_pages() {
    for (label, title) in [
        ("Machine status", "Machine & pairing"),
        ("Privacy & permissions", "Privacy & permissions"),
    ] {
        let mut app = app();
        open_page(&mut app, crate::pages::PageId::App);
        move_to(&mut app, label);
        press(&mut app, Key::Enter);
        shows(&app, SIZES[0], &[title]);
        assert!(!screen(&app, SIZES[0]).contains("Installed build"));
    }
}

#[test]
fn settings_pages_group_their_rows_and_never_invent_a_desktop_setting() {
    for (page, expected) in [
        (
            crate::pages::PageId::Notifications,
            &[
                "Attention alerts",
                "Needs your input",
                "System alerts",
                "Notification content",
                "Notifications inbox",
            ][..],
        ),
        (
            crate::pages::PageId::LiveControl,
            &[
                "Pill position",
                "Not available",
                "Stop immediately",
                "Open Live Control",
                "Browser targets",
            ],
        ),
    ] {
        let mut app = app();
        open_page(&mut app, page);
        shows(&app, (110, 60), expected);
    }
}

#[test]
fn settings_pages_link_the_pages_each_subject_belongs_to() {
    for (page, links) in [
        (
            crate::pages::PageId::Models,
            &["Provider registry", "Provider accounts", "Profile & effort"][..],
        ),
        (
            crate::pages::PageId::Agents,
            &[
                "Team tree",
                "Workspace",
                "Skills",
                "Skill conflict",
                "Cue & Recall",
            ],
        ),
        (
            crate::pages::PageId::Machine,
            &["Machine manager", "Runtime diagnostics"],
        ),
    ] {
        let mut app = app();
        app.id = Some("ses_controls".into());
        open_page(&mut app, page);
        shows(&app, (110, 60), links);
    }
}
