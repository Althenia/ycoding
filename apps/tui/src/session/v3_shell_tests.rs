use super::*;
use crate::{
    atelier::{self, Intent},
    dialog::keys::Outcome as KeysOutcome,
    keymap::KeysAction,
    meeting::Capabilities,
    palette::Command,
    settings::Settings,
    sheet::View,
    terminal::Key,
    view,
};
use serde_json::json;

fn v3_session_app() -> App {
    let mut app = App::new(
        Location {
            directory: "/workspace/ycoding-v3".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_v3_shell".into()),
    );
    app.online = true;
    app.fresh = true;
    app.transcript.info = json!({
        "id": "ses_v3_shell",
        "title": "Terminal parity",
        "model": {"providerID": "anthropic", "id": "claude-sonnet-4-5"},
        "agent": "build",
    });
    app.transcript.messages = vec![
        json!({
            "id": "msg_u1",
            "role": "user",
            "text": "Check terminal parity",
            "time": {"created": 1_000}
        }),
        json!({
            "id": "msg_a1",
            "role": "assistant",
            "parentID": "msg_u1",
            "text": "Ready.",
            "time": {"created": 1_200, "completed": 1_500},
            "content": [{"type": "text", "text": "Ready."}]
        }),
    ];
    app
}

fn v3_home_app() -> App {
    let mut app = App::new(
        Location {
            directory: "/workspace/ycoding-home".into(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.online = true;
    app.fresh = true;
    app
}

fn render_text(app: &App, size: (usize, usize)) -> String {
    view::frame(app, size)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn t01_f1_and_question_away_from_text_open_keys_pane_and_invoke_actions() {
    let mut app = v3_session_app();
    let size = (120, 36);

    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Keys(_)));
    let shown = render_text(&app, size);
    assert!(shown.contains("Shortcuts"), "{shown}");
    assert!(
        shown.contains("↑↓ move · ↵ select · key invoke · esc close"),
        "{shown}"
    );
    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::None));

    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Keys(_)));

    assert!(matches!(app.edit(Key::Down, size), Action::None));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.sheets.view, View::Focus);

    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.edit(Key::Char('1'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.sheets.view, View::Board);

    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::Keys(_)));
    let dot_action = app.edit(Key::Char('d'), size);
    assert!(matches!(dot_action, Action::DotThread(_)));

    app.modal = Modal::None;
    app.switch_view(View::Board);
    app.sheets.composing = true;
    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "?");
    app.sheets.composing = false;
    app.draft.clear();

    app.switch_view(View::Focus);
    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "?");

    app.draft.clear();
    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    let monitor_action = app.edit(Key::Char('r'), size);
    assert!(matches!(monitor_action, Action::Service(_)));
    assert!(matches!(
        &app.modal,
        Modal::Service(dialog) if matches!(dialog.as_ref(), crate::services::Dialog::Status(_))
    ));

    app.modal = Modal::None;
    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.edit(Key::Char('b'), size), Action::None));
    assert!(matches!(app.modal, Modal::Scrap));

    app.modal = Modal::None;
    app.switch_view(View::Timeline);
    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::Keys(_)));
    app.modal = Modal::None;
    app.sheets.composing = true;
    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "?");
    app.sheets.composing = false;
    app.draft.clear();

    app.switch_view(View::Board);
    app.modal = Modal::None;
    app.keymap = crate::keymap::Keymap::new(&json!({"help_show": "none"}));
    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::None));
    assert!(matches!(app.edit(Key::Char('?'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "");
}

#[test]
fn t01_keys_pane_invokes_commands_and_graphics_toggle() {
    let mut app = v3_session_app();
    let size = (120, 36);
    assert_eq!(app.settings.graphics_mode(), "kitty");

    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.edit(Key::Char('g'), size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.settings.graphics_mode(), "text");
    assert!(app.notice.contains("Text fallback"), "{}", app.notice);

    assert!(matches!(
        app.edit(Key::Function(1, false), size),
        Action::None
    ));
    assert!(matches!(app.edit(Key::Char('/'), size), Action::None));
    assert!(matches!(app.modal, Modal::Commands(_)));

    app.modal = Modal::None;
    assert!(matches!(app.run(Command::Commands), Action::None));
    assert!(matches!(app.modal, Modal::Commands(_)));
}

#[test]
fn t05_scrap_edits_persists_per_workspace_and_returns_to_session() {
    let dir = std::env::temp_dir().join(format!("ycoding-tui-scrap-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let settings_file = dir.join("settings.json");
    let _ = std::fs::write(&settings_file, "{}");

    let mut app = v3_session_app();
    app.apply_settings(Settings::read(Some(settings_file.clone())));
    app.draft.insert("active draft");
    let size = (100, 30);

    assert!(matches!(app.run(Command::Scrap), Action::None));
    assert!(matches!(app.modal, Modal::Scrap));
    let empty_screen = render_text(&app, size);
    assert!(empty_screen.contains("Scrap"), "{empty_screen}");
    assert!(
        empty_screen.contains("/workspace/ycoding-v3"),
        "{empty_screen}"
    );
    assert!(empty_screen.contains("Scratch notes…"), "{empty_screen}");

    for ch in "release checklist".chars() {
        assert!(matches!(app.edit(Key::Char(ch), size), Action::None));
    }
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    for ch in "verify T05".chars() {
        assert!(matches!(app.edit(Key::Char(ch), size), Action::None));
    }

    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.id.as_deref(), Some("ses_v3_shell"));
    assert_eq!(app.draft.text(), "active draft");

    let reloaded = Settings::read(Some(settings_file.clone()));
    assert_eq!(
        reloaded.scrap_draft("/workspace/ycoding-v3"),
        "release checklist\nverify T05"
    );

    assert!(matches!(app.run(Command::Scrap), Action::None));
    let reopened = render_text(&app, size);
    assert!(reopened.contains("release checklist"), "{reopened}");
    assert!(reopened.contains("verify T05"), "{reopened}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sessionless_voice_opens_auditions_and_shows_footer_without_session() {
    let mut app = v3_home_app();
    app.capabilities = Capabilities::from_value(json!({
        "voice_enabled": true,
        "voice_configured": true,
        "voice_provider": "google",
        "voice_routes": {
            "choices": [
                {
                    "provider": "google",
                    "label": "Google · Work",
                    "model": "gemini-live",
                    "token": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "selected": true
                }
            ]
        }
    }));
    let size = (120, 32);

    assert!(matches!(
        app.service(crate::services::Next::Voice),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Voice));
    assert!(app.id.is_none());

    let action = app.edit(Key::Char('p'), size);
    assert!(matches!(action, Action::StartVoiceAudition));

    let start_without_session = app.edit(Key::Char('s'), size);
    assert!(matches!(start_without_session, Action::None));
    assert!(app.notice.contains("Session"), "{}", app.notice);

    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::None));

    app.capabilities = Capabilities::from_value(json!({
        "voice_enabled": false,
        "voice_configured": false
    }));
    assert!(matches!(
        app.service(crate::services::Next::Voice),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Voice));
    assert!(matches!(app.edit(Key::Char('p'), size), Action::None));
    let (_, disabled_spots) = atelier::footer(&app, size, None);
    assert!(
        !disabled_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Voice))
    );
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn t04_monitor_lifecycle_tracks_due_and_clears_on_disconnect() {
    let mut app = v3_session_app();
    let action = app.run(Command::Status);
    assert!(matches!(action, Action::Service(_)));
    assert!(matches!(
        &app.modal,
        Modal::Service(dialog) if matches!(dialog.as_ref(), crate::services::Dialog::Status(_))
    ));
    app.services.monitoring_pending = None;
    app.services.monitoring_refresh_at = Some(Instant::now() - Duration::from_secs(1));
    assert!(crate::services::monitor_refresh_at(&app).is_some());
    assert!(crate::services::monitor_due(&mut app).is_some());

    app.disconnected("Connection lost");
    assert!(crate::services::monitor_refresh_at(&app).is_none());
    assert!(app.services.monitoring_pending.is_none());
}

#[test]
fn breakpoints_and_footer_expose_keys_context_and_graphics_toggle() {
    let mut app = v3_session_app();
    let (_, unreported_spots) = atelier::footer(&app, (140, 42), None);
    assert!(
        !unreported_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Context)),
        "unreported context must not fabricate a footer hotspot"
    );
    app.diagnostics = Some(json!({
        "model": {"providerID": "anthropic", "id": "claude-sonnet-4-5"},
        "context": {"total": 24_000, "limit": 200_000, "percent": 12.0}
    }));

    for size in [(80, 24), (100, 30), (140, 42), (200, 58)] {
        let (lines, spots) = atelier::footer(&app, size, None);
        assert!(!lines.is_empty());
        assert!(
            spots.iter().any(|spot| spot.intent == Intent::KeysPane),
            "missing KeysPane hotspot at {size:?}"
        );
        if size.0 >= 100 {
            assert!(
                spots
                    .iter()
                    .any(|spot| spot.intent == Intent::ToggleGraphics),
                "missing ToggleGraphics hotspot at {size:?}"
            );
        }
    }

    let (_, wide_spots) = atelier::footer(&app, (140, 42), None);
    assert!(
        wide_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Context)),
        "ctx percentage in footer should open Context"
    );

    assert!(matches!(
        app.perform_intent(Intent::Run(Command::Context), (140, 42)),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Context(0)));
    app.modal = Modal::None;

    assert_eq!(app.settings.graphics_mode(), "kitty");
    assert!(matches!(
        app.perform_intent(Intent::ToggleGraphics, (140, 42)),
        Action::None
    ));
    assert_eq!(app.settings.graphics_mode(), "text");
    assert!(matches!(
        app.perform_intent(Intent::KeysPane, (140, 42)),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Keys(_)));
}

#[test]
fn board_lane_collapse_moves_focus_and_steps_only_visible_lanes() {
    let mut app = v3_session_app();
    app.sheets.view = View::Board;
    app.sheets.pinned = true;
    app.sheets.unit = Some("msg_u1".into());
    app.sheets.focus = Some(crate::sheet::Key::Prompt("msg_u1".into()));

    assert!(matches!(
        app.perform_intent(Intent::Lane(0), (160, 48)),
        Action::None
    ));
    assert!(app.sheets.lane_collapsed(0));
    assert_ne!(
        app.sheets.focus,
        Some(crate::sheet::Key::Prompt("msg_u1".into())),
        "collapsing the focused lane should advance focus to a visible sheet"
    );

    assert!(matches!(
        app.perform_intent(Intent::Lane(0), (160, 48)),
        Action::None
    ));
    assert!(!app.sheets.lane_collapsed(0));
}

#[test]
fn board_layout_uses_one_tray_row_in_text_fallback_mode() {
    let mut app = v3_session_app();
    app.sheets.view = View::Board;
    app.sheets.composing = true;
    app.draft.attach(vec![crate::clipboard::File {
        name: "diagram.png".into(),
        mime: "image/png",
        bytes: vec![1, 2, 3, 4],
    }]);
    let size = (140, 36);

    assert_eq!(app.settings.graphics_mode(), "kitty");
    let kitty_region = view::board_rows(&app, size);

    assert!(matches!(
        app.perform_intent(Intent::ToggleGraphics, size),
        Action::None
    ));
    assert_eq!(app.settings.graphics_mode(), "text");
    let text_region = view::board_rows(&app, size);
    assert_eq!(
        text_region.end.saturating_sub(kitty_region.end),
        crate::pictures::THUMB_ROWS,
        "text fallback tray should occupy 1 row instead of THUMB_ROWS + 1"
    );
}

#[test]
fn keys_outcome_entries_and_saved_answers_wire_cleanly() {
    let app = v3_session_app();
    let entries = crate::dialog::keys::entries(&app.keymap, true);
    let mut state = crate::dialog::keys::State::default();
    assert_eq!(
        crate::dialog::keys::key(&mut state, &entries, Key::Char('g'), (100, 30)),
        KeysOutcome::Invoke(KeysAction::ToggleImages)
    );
    assert!(
        app.saved_answers
            .list("ses_v3_shell", "msg_a1", 0, "b1", 1)
            .is_empty()
    );
}
