use super::*;
use crate::{
    launch::Selection,
    palette::{self, Command},
    terminal::Key,
    view,
};
use serde_json::json;
use ycoding_client::Location;

const SIZE: (usize, usize) = (140, 42);

fn app() -> App {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_root".into()),
    );
    app.id = Some("ses_root".into());
    app.online = true;
    app.fresh = true;
    app.forms_fresh = true;
    app
}

fn screen(app: &App) -> String {
    crate::testing::grid(&view::frame(app, SIZE))
        .rows()
        .join("\n")
}

fn permission(id: &str, session: &str, title: &str, resource: &str, age: u64) -> decision::Pending {
    decision::Pending::parse(
        decision::Kind::Permission,
        "ses_root",
        &json!({"id":id, "sessionID":session, "rootSessionID":"ses_root", "sessionTitle":title,
            "action":"shell", "resources":[resource], "created": epoch_millis() - age}),
    )
    .unwrap()
}

fn establish(app: &mut App, requests: Vec<decision::Pending>) {
    app.establish_decisions(decision::Kind::Permission, requests);
}

fn line_of(shown: &str, needle: &str) -> usize {
    shown
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("missing {needle:?}: {shown}"))
}

fn row<'a>(shown: &'a str, needle: &str) -> &'a str {
    shown.lines().nth(line_of(shown, needle)).unwrap()
}

#[test]
fn pending_requests_are_grouped_under_the_session_that_asks_with_how_long_each_waited() {
    let mut app = app();
    establish(
        &mut app,
        vec![
            permission("per_1", "ses_build", "Build agent", "cargo build", 300_000),
            permission("per_2", "ses_docs", "Docs agent", "mdbook serve", 7_200_000),
            permission("per_3", "ses_build", "Build agent", "cargo test", 60_000),
        ],
    );
    app.run(Command::Reviews);
    let shown = screen(&app);

    let build = line_of(&shown, "Build agent · ses_build");
    let docs = line_of(&shown, "Docs agent · ses_docs");
    assert!(build < line_of(&shown, "cargo build"), "{shown}");
    assert!(
        line_of(&shown, "cargo build") < line_of(&shown, "cargo test"),
        "{shown}"
    );
    assert!(line_of(&shown, "cargo test") < docs, "{shown}");
    assert!(docs < line_of(&shown, "mdbook serve"), "{shown}");
    assert_eq!(
        shown.matches("Build agent · ses_build").count(),
        1,
        "{shown}"
    );
    assert!(
        row(&shown, "cargo build").contains("asked 5m ago"),
        "{shown}"
    );
    assert!(
        row(&shown, "mdbook serve").contains("asked 2h ago"),
        "{shown}"
    );

    app.edit(Key::Down, SIZE);
    app.edit(Key::Enter, SIZE);
    assert_eq!(
        app.decision_draft.as_ref().unwrap().request.identity.id(),
        "per_3"
    );
}

#[test]
fn an_opened_alert_is_read_and_remains_after_it_resolves_until_dismissed() {
    let mut app = app();
    establish(
        &mut app,
        vec![permission(
            "per_1",
            "ses_root",
            "Build agent",
            "cargo build",
            300_000,
        )],
    );
    app.run(Command::Reviews);
    assert!(
        row(&screen(&app), "cargo build").contains('●'),
        "{}",
        screen(&app)
    );

    app.edit(Key::Enter, SIZE);
    app.edit(Key::Escape, SIZE);
    app.run(Command::Reviews);
    assert!(
        !row(&screen(&app), "cargo build").contains('●'),
        "{}",
        screen(&app)
    );

    establish(&mut app, Vec::new());
    assert!(
        row(&screen(&app), "cargo build").contains("resolved"),
        "{}",
        screen(&app)
    );
    app.edit(Key::Enter, SIZE);
    assert!(matches!(app.modal, Modal::Decisions(0)));
    assert!(screen(&app).contains("cargo build"), "{}", screen(&app));

    app.edit(Key::Char('d'), SIZE);
    let shown = screen(&app);
    assert!(!shown.contains("cargo build"), "{shown}");
    assert!(shown.contains("No pending requests"), "{shown}");
}

#[test]
fn the_inbox_actions_precede_two_line_alerts_and_only_alerts_open() {
    let mut app = app();
    establish(
        &mut app,
        vec![
            permission("per_1", "ses_build", "Build agent", "cargo build", 300_000),
            permission("per_2", "ses_build", "Build agent", "cargo test", 60_000),
        ],
    );
    app.run(Command::Reviews);
    for size in [SIZE, (80, 24)] {
        let shown = crate::testing::grid(&view::frame(&app, size))
            .rows()
            .join("\n");
        let first = line_of(&shown, "cargo build");
        let second = line_of(&shown, "cargo test");
        assert_eq!(
            shown.contains("ACCESS & NAVIGATION"),
            size.0 >= 100,
            "{shown}"
        );
        let actions = line_of(&shown, "Mark all read");
        assert!(
            actions < first && line_of(&shown, "Notification settings") < first,
            "{shown}"
        );
        assert!(second >= first + 2, "{shown}");
        let at = |row| view::legacy_dialog_index(&app, size, row, size.0 / 2);
        assert_eq!(at(actions), None);
        assert_eq!(at(first), Some(0));
        assert_eq!(at(first - 1), Some(0));
        assert_eq!(at(second), Some(1));
        assert_eq!(at(second - 1), Some(1));
        if size.0 >= 100 {
            assert_eq!(view::legacy_dialog_index(&app, size, first, 8), None);
        }
    }
    app.edit(Key::Char('a'), SIZE);
    assert!(!row(&screen(&app), "cargo build").contains('●'));
    assert_eq!(app.inbox_decisions().count(), 2);
    let selected = line_of(&screen(&app), "cargo test");
    app.edit(
        Key::Click {
            row: selected - 1,
            col: 64,
        },
        SIZE,
    );
    assert_eq!(
        app.decision_draft.as_ref().unwrap().request.identity.id(),
        "per_2"
    );
}

#[test]
fn the_inbox_scrolls_to_the_selected_request_without_mixing_asking_sessions() {
    let mut app = app();
    establish(
        &mut app,
        (0..24)
            .map(|index| {
                permission(
                    &format!("per_{index}"),
                    &format!("ses_{index}"),
                    "Build",
                    &format!("cargo test case-{index}"),
                    60_000,
                )
            })
            .collect(),
    );
    app.run(Command::Reviews);
    let size = (80, 20);
    for _ in 0..23 {
        app.edit(Key::Down, size);
    }
    let shown = crate::testing::grid(&view::frame(&app, size))
        .rows()
        .join("\n");
    assert!(
        shown.contains("Build · ses_23") && shown.contains("case-23"),
        "{shown}"
    );
    let last = line_of(&shown, "case-23");
    assert_eq!(view::legacy_dialog_index(&app, size, last, 32), Some(23));
    app.edit(Key::Enter, size);
    assert_eq!(
        app.decision_draft.as_ref().unwrap().request.identity.id(),
        "per_23"
    );
}

#[test]
fn read_all_marks_every_alert_read_and_removes_none() {
    let mut app = app();
    establish(
        &mut app,
        vec![
            permission("per_1", "ses_build", "Build agent", "cargo build", 300_000),
            permission("per_2", "ses_docs", "Docs agent", "mdbook serve", 60_000),
        ],
    );
    app.run(Command::Reviews);
    let unread = screen(&app);
    assert!(
        row(&unread, "cargo build").contains('●') && row(&unread, "mdbook serve").contains('●'),
        "{unread}"
    );
    app.edit(Key::Char('a'), SIZE);
    let shown = screen(&app);
    assert!(
        !row(&shown, "cargo build").contains('●') && !row(&shown, "mdbook serve").contains('●'),
        "{shown}"
    );
    assert!(
        shown.contains("cargo build") && shown.contains("mdbook serve"),
        "{shown}"
    );
    assert_eq!(app.inbox_decisions().count(), 2);
}

#[test]
fn dismissing_a_request_that_is_still_waiting_only_marks_it_read() {
    let mut app = app();
    establish(
        &mut app,
        vec![permission(
            "per_1",
            "ses_root",
            "Build agent",
            "cargo build",
            300_000,
        )],
    );
    app.run(Command::Reviews);
    assert!(matches!(app.edit(Key::Char('d'), SIZE), Action::None));
    let shown = screen(&app);
    assert!(!row(&shown, "cargo build").contains('●'), "{shown}");
    assert_eq!(app.inbox_decisions().count(), 1);
}

#[test]
fn an_alert_left_behind_by_a_session_switch_opens_its_session_and_is_not_called_resolved() {
    let mut app = app();
    establish(
        &mut app,
        vec![permission(
            "per_1",
            "ses_build",
            "Build agent",
            "cargo build",
            300_000,
        )],
    );
    app.switch("ses_other".into());
    app.fresh = true;
    app.run(Command::Reviews);
    let shown = screen(&app);
    assert!(
        row(&shown, "cargo build").contains("open its Session"),
        "{shown}"
    );
    assert!(!shown.contains("resolved"), "{shown}");
    let Action::Switch(target) = app.edit(Key::Enter, SIZE) else {
        panic!("the alert did not open its Session")
    };
    assert_eq!(target, "ses_build");
}

fn history_app() -> App {
    let mut app = app();
    app.transcript.still = true;
    app.transcript.messages = (0..6)
        .flat_map(|index| {
            let answer = (1..=8)
                .map(|line| format!("Answer {index} line {line}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            [
                json!({"id": format!("msg_user_{index}"), "type": "user", "text": format!("Question {index}"),
                    "time": {"created": index * 10_000 + 1, "consumed": index * 10_000 + 2}}),
                json!({"id": format!("msg_assistant_{index}"), "type": "assistant", "agent": "build",
                    "content": [{"type": "text", "text": answer}], "finish": "stop",
                    "time": {"created": index * 10_000 + 2_000, "completed": index * 10_000 + 4_000}}),
            ]
        })
        .collect();
    app
}

fn anchor(app: &App) -> Option<(String, usize)> {
    app.transcript
        .anchor
        .as_ref()
        .map(|anchor| (anchor.id.clone(), anchor.line))
}

fn offers_return(app: &App) -> bool {
    palette::options(app).1.contains(&Command::ReturnPosition)
}

#[test]
fn a_jump_keeps_the_reading_position_and_returns_to_it_once() {
    let mut app = history_app();
    app.transcript.anchor = Some(crate::transcript::Anchor {
        id: "msg_assistant_2".into(),
        line: 3,
    });
    assert!(!offers_return(&app));

    app.run(Command::FirstMessage);
    assert_eq!(anchor(&app), Some(("msg_user_0".into(), 0)));
    assert!(offers_return(&app));

    app.edit(Key::Ctrl('x'), SIZE);
    app.edit(Key::Char('.'), SIZE);
    assert_eq!(anchor(&app), Some(("msg_assistant_2".into(), 3)));
    assert!(!offers_return(&app));
}

#[test]
fn returning_from_a_jump_made_at_the_latest_message_follows_the_latest_again() {
    let mut app = history_app();
    app.run(Command::LastUser);
    assert!(anchor(&app).is_some());
    app.run(Command::ReturnPosition);
    assert_eq!(anchor(&app), None);
}

#[test]
fn a_return_position_is_not_offered_in_another_session() {
    let mut app = history_app();
    app.run(Command::FirstMessage);
    app.switch("ses_other".into());
    app.transcript.messages = history_app().transcript.messages;
    assert!(!offers_return(&app));
}

#[test]
fn a_request_without_a_session_title_is_grouped_under_the_open_sessions_title() {
    let mut app = app();
    app.transcript.info = json!({"title": "Blocked member"});
    let item = json!({"id": "per_1", "sessionID": "ses_root", "action": "shell",
        "resources": ["cargo build"], "created": epoch_millis()});
    establish(
        &mut app,
        vec![decision::Pending::parse(decision::Kind::Permission, "ses_root", &item).unwrap()],
    );
    app.run(Command::Reviews);
    let shown = screen(&app);

    let page = &shown[shown.find("Notifications inbox").unwrap()..];
    assert!(page.contains("Blocked member"), "{shown}");
    assert!(!shown.contains("ses_root"), "{shown}");
}
