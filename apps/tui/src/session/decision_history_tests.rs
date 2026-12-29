use super::*;
use crate::{
    launch::Selection,
    palette::{self, Command},
    terminal::Key,
    view,
};
use serde_json::json;
use ycoding_client::Location;

fn session_app(id: &str) -> App {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact(id.into()),
    );
    app.online = true;
    app.fresh = true;
    app.forms_fresh = true;
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    crate::testing::grid(&view::frame(app, size))
        .rows()
        .join("\n")
}

fn sample_status_payload() -> Value {
    json!({
        "data": {
            "rootSessionID": "ses_root",
            "customRules": 1,
            "approvals": 2,
            "blocked": 1,
            "counters": [],
            "invalidFiles": [],
            "decisions": [
                {
                    "sessionID": "ses_child_a",
                    "created": 1_766_300_400_000u64,
                    "requestID": "grq_manual",
                    "reply": "once",
                    "decidedBy": "manual",
                    "ruleIDs": ["rm_rf"]
                },
                {
                    "sessionID": "ses_child_b",
                    "created": 1_766_300_300_000u64,
                    "requestID": "grq_model",
                    "reply": "always",
                    "decidedBy": "decision-model",
                    "authority": "baseline",
                    "choice": "allow",
                    "confidence": 0.92,
                    "ruleIDs": ["shell_read"]
                },
                {
                    "sessionID": "ses_coord",
                    "created": 1_766_300_200_000u64,
                    "requestID": "grq_coord",
                    "reply": "reject",
                    "decidedBy": "coordinator",
                    "ruleIDs": ["net_egress"]
                },
                {
                    "sessionID": "ses_unknown",
                    "created": 1_766_300_100_000u64,
                    "requestID": "grq_unknown",
                    "reply": "reject",
                    "decidedBy": "future-source"
                },
                {
                    "sessionID": "ses_expired",
                    "created": 1_766_300_050_000u64,
                    "requestID": "grq_exp",
                    "reply": "reject",
                    "reason": "expired",
                    "decidedBy": "manual"
                },
                {
                    "sessionID": "ses_cancelled",
                    "requestID": "grq_can",
                    "reply": "reject",
                    "reason": "cancelled",
                    "decidedBy": "decision-model"
                }
            ],
            "dismissals": []
        }
    })
}

#[test]
fn decision_history_command_and_review_shortcut_dispatch_action_and_render() {
    let mut app = session_app("ses_root");
    assert!(app.decisions.is_empty());

    let (options, commands) = palette::options(&app);
    assert!(commands.contains(&Command::DecisionHistory));
    assert!(options.iter().any(|opt| opt.title == "Decision history"));
    assert_eq!(
        palette::slash(&app, "decision-history"),
        Some(Command::DecisionHistory)
    );
    assert_eq!(palette::slash(&app, "decisions"), None);

    let action = app.run(Command::Reviews);
    assert!(matches!(action, Action::None));
    assert!(matches!(app.modal, Modal::Decisions(0)));
    let review_screen = screen(&app, (110, 32));
    assert!(review_screen.contains("No pending requests"));
    assert!(review_screen.contains("h history"));

    let open = app.edit(Key::Char('h'), (110, 32));
    assert!(matches!(open, Action::DecisionHistory));
    assert!(matches!(app.modal, Modal::DecisionHistory(0)));
    assert!(app.decision_history.loading);
    assert!(screen(&app, (110, 32)).contains("Loading decision history…"));

    assert!(app.settle_decision_history(1, 1, "ses_root", Ok(sample_status_payload())));
    let wide = screen(&app, (110, 44));
    for expected in [
        "Decision history",
        "Allowed once · rm_rf",
        "Allowed for Session · shell_read",
        "Automatic · decision model · 2025-12-21",
        "Coordinator · 2025-12-21",
        "Denied Decision maker unrecorded",
        "Expired did not run",
        "Cancelled did not run",
        "grq_manual · scope ses_child_a",
        "Time unrecorded",
        "ses_child_a",
        "ses_root",
    ] {
        assert!(wide.contains(expected), "missing {expected} in:\n{wide}");
    }
    for (outcome, maker) in [
        ("Allowed once · rm_rf", "Manual"),
        (
            "Allowed for Session · shell_read",
            "Automatic · decision model",
        ),
        ("Denied · net_egress", "Coordinator"),
    ] {
        let at = wide.find(outcome).unwrap() + outcome.len();
        let row = wide[at..].split('\n').next().unwrap_or_default();
        assert!(row.contains(maker), "{outcome}: {row}");
    }
    assert!(!wide.contains("automatic · coordinator"), "{wide}");
    assert!(!wide.contains("Expired Manual"), "{wide}");
    assert!(!wide.contains("Cancelled Automatic"), "{wide}");

    for unselected in ["grq_model", "grq_coord", "grq_can"] {
        assert!(!wide.contains(unselected), "{unselected} in:\n{wide}");
    }
    assert!(wide.contains("choice allow · confidence 92%"), "{wide}");
    let painted = crate::decision_history::panel(&app.decision_history, 0, (110, 44));
    assert!(
        painted
            .panel
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .all(|(style, _)| style.foreground_color != Some(crate::chrome::WARNING))
    );
    assert!(matches!(app.edit(Key::Down, (110, 44)), Action::None));
    let second = screen(&app, (110, 44));
    assert!(second.contains("grq_model · scope ses_child_b"), "{second}");
    assert!(!second.contains("grq_manual"), "{second}");
    assert!(matches!(app.edit(Key::Up, (110, 44)), Action::None));

    let narrow = screen(&app, (80, 24));
    assert!(narrow.contains("Decision history"), "{narrow}");
    assert!(narrow.contains("Esc close"), "{narrow}");

    assert!(matches!(app.edit(Key::Down, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(1)));
    assert!(matches!(app.edit(Key::End, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(5)));
    assert!(matches!(app.edit(Key::Up, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(4)));
    assert!(matches!(app.edit(Key::Home, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(0)));
    assert!(matches!(app.edit(Key::PageDown, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(5)));
    assert!(matches!(app.edit(Key::PageUp, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::DecisionHistory(0)));

    assert!(matches!(
        app.edit(Key::Char('r'), (80, 24)),
        Action::DecisionHistory
    ));
    assert!(app.decision_history.loading);
    assert!(matches!(
        app.edit(Key::Ctrl('r'), (80, 24)),
        Action::DecisionHistory
    ));
    assert!(app.decision_history.loading);

    assert!(matches!(app.edit(Key::Escape, (80, 24)), Action::None));
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn decision_history_ignores_out_of_order_replies_and_clears_on_reset() {
    let mut app = session_app("ses_a");
    assert!(matches!(
        app.run(Command::DecisionHistory),
        Action::DecisionHistory
    ));
    assert!(matches!(app.modal, Modal::DecisionHistory(0)));

    app.id = Some("ses_b".into());
    assert!(!app.settle_decision_history(1, 2, "ses_a", Ok(sample_status_payload())));
    assert!(!app.decision_history.loaded);
    assert!(app.decision_history.entries.is_empty());

    assert!(!app.settle_decision_history(2, 2, "ses_a", Ok(sample_status_payload())));
    assert!(!app.decision_history.loaded);
    assert!(app.decision_history.entries.is_empty());

    assert!(app.settle_decision_history(2, 2, "ses_b", Ok(sample_status_payload())));
    assert!(app.decision_history.loaded);
    assert!(!app.decision_history.entries.is_empty());

    app.reset();
    assert!(matches!(app.modal, Modal::None));
    assert!(!app.decision_history.loading);
    assert!(!app.decision_history.loaded);
    assert!(app.decision_history.error.is_none());
    assert!(app.decision_history.root_session_id.is_none());
    assert!(app.decision_history.entries.is_empty());
}

#[test]
fn decision_history_distinguishes_unread_missing_and_empty_states() {
    let mut app = session_app("ses_root");
    app.modal = Modal::DecisionHistory(0);
    let unread = screen(&app, (100, 30));
    assert!(
        unread.contains("Decision history has not been read yet"),
        "{unread}"
    );

    assert!(app.settle_decision_history(
        1,
        1,
        "ses_root",
        Ok(json!({ "data": { "rootSessionID": "ses_root" } }))
    ));
    let missing = screen(&app, (100, 30));
    assert!(
        missing.contains("Decision history missing from status response"),
        "{missing}"
    );
    assert!(
        !missing.contains("No decision history recorded"),
        "{missing}"
    );

    assert!(app.settle_decision_history(
        1,
        1,
        "ses_root",
        Ok(json!({ "data": { "rootSessionID": "ses_root", "decisions": [] } }))
    ));
    let empty = screen(&app, (100, 30));
    assert!(empty.contains("No decision history recorded"), "{empty}");
    assert!(!empty.contains("grq_"), "{empty}");
}

#[test]
fn decision_history_sanitizes_control_sequences_in_session_frame() {
    let mut app = session_app("ses_root");
    app.modal = Modal::DecisionHistory(0);
    assert!(app.settle_decision_history(
        1,
        1,
        "ses_root",
        Ok(json!({
            "rootSessionID": "ses_\u{1b}[31mroot",
            "decisions": [{
                "sessionID": "ses_\u{1b}]0;evil\u{7}",
                "created": 1_766_300_400_000u64,
                "requestID": "grq_\u{1b}[2J",
                "reply": "reject",
                "decidedBy": "\u{1b}[32mweird",
                "ruleIDs": ["rule_\u{1b}x"]
            }]
        }))
    ));
    let rendered = screen(&app, (110, 40));
    assert!(!rendered.contains('\u{1b}'));
    assert!(!rendered.contains('\u{7}'));
}

#[test]
fn decision_history_fallback_frame_renders_title_content_and_all_control_footer() {
    let mut app = session_app("ses_root");
    app.modal = Modal::DecisionHistory(1);
    assert!(app.settle_decision_history(1, 1, "ses_root", Ok(sample_status_payload())));
    let controls = [
        "↑↓ select",
        "PgUp/PgDn page",
        "Home/End jump",
        "r refresh",
        "Esc close",
    ];

    let wide = screen(&app, (110, 44));
    assert!(wide.contains("Decision history"), "{wide}");
    for control in controls {
        assert!(wide.contains(control), "missing {control} in:\n{wide}");
    }

    let fallback = screen(&app, (110, 12));
    for expected in [
        "Decision history",
        "Scope family: ses_root",
        "Allowed for Session · shell_read",
        "Automatic · decision model",
    ] {
        assert!(
            fallback.contains(expected),
            "missing {expected} in:\n{fallback}"
        );
    }
    for control in controls {
        assert!(
            fallback.contains(control),
            "missing {control} in:\n{fallback}"
        );
    }

    for size in [(80, 24), (80, 12), (110, 12)] {
        assert!(matches!(app.edit(Key::End, size), Action::None));
        let end = screen(&app, size);
        for label in controls
            .into_iter()
            .chain(["Scope family: ses_root", "Cancelled did not run"])
        {
            assert!(end.contains(label), "{size:?} missing {label} in:\n{end}");
        }
        let (row, col) = end
            .lines()
            .enumerate()
            .find_map(|(row, line)| {
                let at = line.find("Expired did not run")?;
                Some((row, terminal::cell_width(&line[..at])))
            })
            .expect("the preceding decision is visible");
        assert!(matches!(
            app.edit(Key::MouseDown { row, col }, size),
            Action::None
        ));
        assert!(matches!(
            app.edit(Key::Click { row, col }, size),
            Action::None
        ));
        assert!(matches!(app.modal, Modal::DecisionHistory(4)));
        let expanded = screen(&app, (110, 44));
        assert!(
            expanded.contains("grq_exp · scope ses_expired"),
            "{expanded}"
        );
        assert!(
            !expanded.contains("grq_can · scope ses_cancelled"),
            "{expanded}"
        );
    }

    assert!(matches!(
        app.edit(Key::Ctrl('r'), (80, 12)),
        Action::DecisionHistory
    ));
    assert!(app.settle_decision_history(1, 1, "ses_root", Err("offline".to_owned())));
    let failed = screen(&app, (80, 12));
    for label in controls.into_iter().chain([
        "Scope family: ses_root",
        "Refresh failed: offline",
        "Expired did not run",
    ]) {
        assert!(failed.contains(label), "missing {label} in:\n{failed}");
    }

    let mut empty = session_app("ses_root");
    empty.modal = Modal::DecisionHistory(0);
    let empty_fallback = screen(&empty, (110, 12));
    assert!(
        empty_fallback.contains("Decision history has not been read yet"),
        "{empty_fallback}"
    );
}
