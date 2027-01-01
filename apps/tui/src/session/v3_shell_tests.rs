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
    assert_eq!(app.visible_destination(), Some("help"));
    let shown = render_text(&app, size);
    assert!(
        shown.contains("Keyboard guide")
            && shown.contains("All screens")
            && shown.contains("Toggle sidebar"),
        "{shown}"
    );
    assert!(
        shown.contains("Use arrows and Enter to choose an item.")
            && shown.contains("Esc")
            && shown.contains("Return"),
        "{shown}"
    );
    assert!(matches!(app.edit(Key::End, size), Action::None));
    let last = render_text(&app, size);
    assert!(
        last.contains("Keyboard shortcuts") && last.contains("Terminal graphics"),
        "{last}"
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
    assert_eq!(app.visible_destination(), Some("help"));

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
    assert_eq!(app.visible_destination(), Some("help"));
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
    app.edit(Key::Char('i'), size);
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
        Modal::Service(dialog) if matches!(dialog.as_ref(), crate::services::Dialog::Monitor(_))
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
    assert_eq!(app.visible_destination(), Some("help"));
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
    assert!(app.finder_open());
    assert!(render_text(&app, size).contains("ALL SCREENS"));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert_eq!(app.visible_destination(), Some("help"));
    assert!(matches!(app.edit(Key::Ctrl('x'), size), Action::None));
    assert!(matches!(app.edit(Key::Char('/'), size), Action::None));
    assert!(matches!(app.modal, Modal::Commands(_)));
    assert!(render_text(&app, size).contains("Commands"));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert_eq!(app.visible_destination(), Some("help"));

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
    let session_screen = render_text(&app, size);

    assert!(matches!(app.run(Command::Scrap), Action::None));
    assert!(matches!(app.modal, Modal::Scrap));
    let empty_screen = render_text(&app, size);
    let top_bar = session_screen.lines().nth(1).unwrap();
    assert!(session_screen.lines().next().unwrap().trim().is_empty());
    assert!(top_bar.contains("Terminal parity") && top_bar.contains("F2  Menu"));
    assert!(empty_screen.lines().next().unwrap().trim().is_empty());
    let scrap_bar = empty_screen.lines().nth(1).unwrap();
    assert!(
        scrap_bar.trim_start().starts_with("▚▞ / Debug log  ")
            && scrap_bar.trim_end().ends_with("F2  Menu"),
        "{scrap_bar}"
    );
    assert_eq!(session_screen.lines().nth(2), empty_screen.lines().nth(2));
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
    assert_eq!(render_text(&app, size).lines().nth(1), Some(top_bar));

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
fn runtime_diagnostics_keep_visible_columns_while_samples_arrive() {
    use crate::services::{self, Request, Response};

    for size in [(168, 48), (80, 24)] {
        let mut app = v3_session_app();
        app.set_terminal_width(size.0);
        app.services
            .monitor
            .record_from_monitoring(&json!({}), Some(415.0));
        let Action::Service(requests) = app.show_destination("status") else {
            panic!("Status should request a monitoring sample");
        };
        let sample = app.services.monitoring_pending.expect("initial sample");
        let anchors = |app: &App, reading: &str, incident: &str, inventory: &str| {
            assert_eq!(app.workbench_id(), "status");
            let rows = crate::testing::grid(&view::frame(app, size)).rows();
            let position = |label: &str, text: &str| {
                let (y, row) = rows
                    .iter()
                    .enumerate()
                    .skip(4)
                    .take(size.1 - 8)
                    .find(|(_, row)| row.contains(label))
                    .unwrap_or_else(|| panic!("missing {label} at {size:?}"));
                let (before, _) = row
                    .split_once(text)
                    .unwrap_or_else(|| panic!("missing {text} on {label} at {size:?}: {row}"));
                (terminal::cell_width(before), y)
            };
            position("round trip · last", reading);
            let mut fixed = vec![
                position("Last 60 seconds", "▌"),
                position("Transport", "Transport"),
                position("Transport", "not reported"),
                position("Projection delay", "not reported"),
            ];
            if size.0 == 168 {
                position("Last interruption", incident);
                position("Plugins", inventory);
                fixed.extend([
                    position("Reconnect", "↵ Reconnect"),
                    position("Reconnect", "Close this connection and open a new one"),
                    position("Diagnostic preferences", "↵ Open"),
                    position("YCoding", "Connected"),
                ]);
            }
            fixed
        };
        let initial = anchors(&app, "415 ms", "not reported", "Loading plugin inventory");
        let plugins = requests
            .iter()
            .find_map(|request| match request {
                Request::Plugins(serial) => Some(*serial),
                _ => None,
            })
            .expect("plugin inventory request");
        let inventory = services::decode_plugins(&json!([
            {"id":"example.lint", "kind":"extension", "tools":["lint.check"]}
        ]))
        .unwrap();
        assert!(services::settle(&mut app, Response::Plugins(plugins, Ok(inventory))).is_none());
        assert_eq!(
            anchors(&app, "415 ms", "not reported", "1 loaded · 1 tool"),
            initial
        );
        let report = json!({
            "scope":"machine", "live":{"state":"healthy", "observedAtMs":7000},
            "historical":{"availability":"fresh",
                "rows":[{"metric":"transcript_snapshot_serialize_micros", "unit":"microseconds", "samples":3}],
                "incidents":[{"metric":"rpc_read_micros", "outcome":"failed", "atMs":5000}]}
        });
        assert!(
            services::settle(
                &mut app,
                Response::Monitoring(sample, Ok(report), Some(143.0))
            )
            .is_none()
        );
        let populated = anchors(
            &app,
            "143 ms",
            "rpc_read_micros failed · 1970-01-01T00:00:05.000Z",
            "1 loaded · 1 tool",
        );
        assert_eq!(
            populated, initial,
            "columns moved on settlement at {size:?}"
        );
        app.services.monitoring_refresh_at = Some(Instant::now());
        let Some(Request::Monitoring(refresh)) = services::monitor_due(&mut app) else {
            panic!("expected a refresh");
        };
        assert_ne!(sample, refresh);
        assert!(services::monitor_due(&mut app).is_none());
        let fresh = json!({"scope":"machine", "live":{"state":"healthy", "observedAtMs":9000},
            "historical":{"availability":"fresh", "rows":[], "incidents":[]}});
        assert!(
            services::settle(
                &mut app,
                Response::Monitoring(refresh, Ok(fresh), Some(21.0))
            )
            .is_none()
        );
        let updated = anchors(&app, "21 ms", "not reported", "1 loaded · 1 tool");
        assert_eq!(updated, initial, "columns moved on refresh at {size:?}");
    }
}

#[test]
fn debug_page_keeps_its_selection_when_a_status_reply_arrives() {
    for size in [(168, 48), (80, 24)] {
        let mut app = v3_session_app();
        app.set_terminal_width(size.0);
        assert!(matches!(app.show_destination("status"), Action::Service(_)));
        let serial = app.services.monitoring_pending.unwrap();
        assert!(
            matches!(app.show_destination("debug"), Action::Service(reads) if reads.is_empty())
        );
        assert!(matches!(app.edit(Key::Down, size), Action::None));
        let debug = |app: &App| {
            assert_eq!(app.workbench_id(), "debug");
            let grid = crate::testing::grid(&view::frame(app, size));
            assert!(grid.rows().iter().any(|row| row.contains("▌    Event log")));
            let (x, y, width, height) = atelier::page_geometry(size);
            (y..y + height)
                .map(|i| grid.row(i)[x..x + width].to_vec())
                .collect::<Vec<_>>()
        };
        let before = debug(&app);
        let reply = crate::services::Response::Monitoring(
            serial,
            Ok(json!({"live":{"state":"healthy"}})),
            Some(12.0),
        );
        assert!(crate::services::settle(&mut app, reply).is_none());
        assert_eq!(app.services.monitor.round_trip_line().0, "12.0 ms");
        assert_eq!(debug(&app), before);
    }
}

#[test]
fn the_runtime_monitor_shows_its_samples_and_opens_diagnostics() {
    let mut app = v3_session_app();
    let size = (100, 30);
    assert!(matches!(
        crate::services::open_monitor(&mut app),
        crate::services::Next::Requests(_)
    ));
    let shown = view::frame(&app, size)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Runtime monitor",
        "Round trip",
        "RSS",
        "CPU",
        "Runtime diagnostics",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }
    assert!(!shown.contains("MCP servers"), "{shown}");
    for _ in 0..3 {
        app.edit(Key::Down, size);
    }
    app.edit(Key::Enter, size);
    assert!(matches!(
        &app.modal,
        Modal::Service(dialog) if matches!(dialog.as_ref(), crate::services::Dialog::Status(_))
    ));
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
        assert!(
            !spots
                .iter()
                .any(|spot| spot.intent == Intent::ToggleGraphics)
        );
        let guide = spots
            .iter()
            .find(|spot| spot.intent == Intent::KeysPane)
            .unwrap();
        assert_eq!(guide.row, 1);
        assert!(lines[1].text.ends_with("F1 Keys"));
        assert!(matches!(
            app.edit(Key::Function(1, false), size),
            Action::None
        ));
        assert!(matches!(app.edit(Key::End, size), Action::None));
        let shown = render_text(&app, size);
        let graphics = shown
            .lines()
            .find(|line| line.contains("Terminal graphics"))
            .expect("graphics in Keys");
        assert!(graphics.contains("kitty"), "{size:?}: {graphics}");
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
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
        Action::ContextCompactions(..)
    ));
    assert!(matches!(app.modal, Modal::Context(_)));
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
    assert_eq!(app.visible_destination(), Some("help"));
    app.edit(Key::End, (140, 42));
    let guide = render_text(&app, (140, 42));
    let (row, col) = guide
        .lines()
        .enumerate()
        .find_map(|(y, line)| {
            Some((
                y,
                crate::terminal::cell_width(line.split_once("Terminal graphics")?.0),
            ))
        })
        .expect("graphics in the guide");
    assert!(matches!(
        app.edit(Key::MouseDown { row, col }, (140, 42)),
        Action::None
    ));
    assert!(matches!(
        app.edit(Key::Click { row, col }, (140, 42)),
        Action::None
    ));
    assert_eq!(app.settings.graphics_mode(), "kitty");
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn narrow_footer_drops_idle_approval_before_keys_and_keeps_active_mixed_mode() {
    let mut app = v3_session_app();
    app.transcript.info["agent"] = json!("build");
    app.transcript.info["model"] = json!({"providerID": "test", "id": "test-model"});
    app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
    app.agents = vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
    app.autonomy = json!({
        "revision": 1,
        "permissions": "manual",
        "guardrails": "manual",
        "answers": "manual",
        "effective": {
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "execution": "sandboxed"
        }
    });
    let (manual_lines, manual_spots) = atelier::footer(&app, (80, 24), None);
    let manual_text = manual_lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        manual_spots
            .iter()
            .any(|spot| spot.intent == Intent::KeysPane),
        "default manual 80x24 footer dropped KeysPane: {manual_text:?}"
    );
    assert!(
        !manual_spots
            .iter()
            .any(|spot| spot.intent == Intent::ToggleGraphics)
            && manual_spots
                .iter()
                .any(|spot| spot.intent == Intent::Run(Command::Approval)),
        "manual approval must remain actionable, graphics belongs in Keys: {manual_text:?}"
    );
    assert!(
        manual_text.contains("Approval: Always Ask")
            && manual_text.contains("Sandboxed")
            && manual_text.contains("F1 Keys"),
        "{manual_text:?}"
    );

    app.autonomy["permissions"] = json!("approve_for_me");
    app.autonomy["effective"]["permissions"] = json!("approve_for_me");
    let (mixed_lines, _) = atelier::footer(&app, (80, 24), None);
    let mixed_text = mixed_lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        mixed_text.contains("Approval: Mixed"),
        "active Mixed 80x24 footer dropped approval state: {mixed_text:?}"
    );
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

fn saved_neon_session_app() -> App {
    let mut app = v3_session_app();
    app.transcript
        .info
        .as_object_mut()
        .expect("session info object")
        .remove("agent");
    app.transcript.info["model"] = json!({
        "providerID": "antigravity",
        "id": "gemini-4-neon",
        "variant": "low",
    });
    app.providers = vec![json!({
        "id": "antigravity",
        "name": "Antigravity",
    })];
    app.models = vec![json!({
        "providerID": "antigravity",
        "id": "gemini-4-neon",
        "name": "Gemini 4 Neon",
    })];
    app.autonomy = json!({
        "revision": 1,
        "permissions": "auto",
        "guardrails": "auto",
        "answers": "auto",
        "effective": {
            "permissions": "auto",
            "guardrails": "auto",
            "answers": "auto",
            "execution": "sandboxed",
            "deferred": false,
        }
    });
    app
}

fn check_model(app: &App, size: (usize, usize)) {
    let frame = view::frame(app, size);
    let line = &frame.lines[size.1 - 6].text;
    let (prefix, _) = line
        .split_once("Gemini 4 Neon · low ▾")
        .unwrap_or_else(|| panic!("model and variant at {size:?}: {line}"));
    let col = crate::terminal::cell_width(prefix);
    let hits = view::hotspots(app, size);
    assert_eq!(
        atelier::at(&hits, size.1 - 6, col),
        Some(&Intent::Run(Command::Models))
    );
    assert!(!frame.lines[size.1 - 3].text.contains("Gemini"));
}

#[test]
fn restored_session_status_fits_beside_the_index_without_losing_safety_or_telemetry() {
    let mut app = saved_neon_session_app();
    app.diagnostics = Some(json!({
        "model":{"providerID":"antigravity", "id":"gemini-4-neon", "variant":"low"},
        "context":{"total":42000,"limit":1048576}
    }));
    for size in [(140, 40), (168, 48)] {
        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
        let status = &rows[size.1 - 3];
        check_model(&app, size);
        for item in ["Approval: Auto", "Sandboxed", "F1 Keys"] {
            assert!(status.contains(item), "missing {item}: {status}");
        }
        assert!(
            !rows[0].contains("ready")
                && !rows[0].contains("Last reported")
                && !status.contains("defer")
        );
        let usage = super::sheet_tests::current_usage(&app, size);
        assert!(
            usage.contains("Last reported: 42,000 tokens") && usage.contains("Defer off"),
            "{usage}"
        );
    }
    for model in [
        json!({"providerID":"antigravity", "id":"gemini-4-neon"}),
        json!({"providerID":"antigravity", "id":"other", "variant":"low"}),
    ] {
        app.diagnostics.as_mut().unwrap()["model"] = model;
        let rows = crate::testing::grid(&view::frame(&app, (140, 40))).rows();
        assert!(!rows[0].contains("Last reported") && !rows[0].contains("42,000"));
        let usage = super::sheet_tests::current_usage(&app, (140, 40));
        assert!(!usage.contains("Last reported") && !usage.contains("42,000"));
    }
}

#[test]
fn dock_footer_preserves_defer_and_controls_for_long_saved_neon_model_at_140x40() {
    let mut app = saved_neon_session_app();
    let (lines, spots) = atelier::footer(&app, (140, 40), None);
    let row = &lines[1].text;
    assert_eq!(crate::terminal::cell_width(row), 140, "{row:?}");
    for expected in ["Default agent", "Approval: Auto", "Sandboxed", "F1 Keys"] {
        assert!(row.contains(expected), "missing {expected:?} in {row:?}");
    }
    assert!(
        lines
            .iter()
            .enumerate()
            .all(|(index, line)| index == 1 || line.text.trim().is_empty())
    );
    for intent in [
        Intent::Run(Command::Agents),
        Intent::Run(Command::Approval),
        Intent::Run(Command::Sandbox),
        Intent::KeysPane,
    ] {
        assert!(
            spots.iter().any(|spot| spot.intent == intent),
            "missing {intent:?} in {row:?}"
        );
    }
    for intent in [
        Intent::Run(Command::GoalToggle),
        Intent::Run(Command::Defer),
        Intent::ToggleGraphics,
        Intent::Run(Command::Models),
    ] {
        assert!(!spots.iter().any(|spot| spot.intent == intent));
    }
    check_model(&app, (140, 40));
    assert!(render_text(&app, (140, 40)).contains("Antigravity/Gemini 4 Neon · low ▾"));
    let usage = super::sheet_tests::current_usage(&app, (140, 40));
    assert!(
        usage.contains("Goal not reported · Defer off · Graphics kitty"),
        "{usage}"
    );
    let commands = crate::palette::options(&app).1;
    for command in [Command::Usage, Command::GoalToggle, Command::Defer] {
        assert!(commands.contains(&command), "{command:?}");
    }

    app.diagnostics = Some(json!({
        "context": {"total": 66_000, "limit": 200_000, "percent": 33.0},
        "cache": {"readReported": true, "hitRatio": 0.62},
    }));
    let (telem_lines, telem_spots) = atelier::footer(&app, (140, 40), None);
    let telem_row = &telem_lines[1].text;
    assert_eq!(crate::terminal::cell_width(telem_row), 140, "{telem_row:?}");
    for expected in [
        "Approval: Auto",
        "Sandboxed",
        "Context ━━━─────── 33%",
        "F1 Keys",
    ] {
        assert!(
            telem_row.contains(expected),
            "missing {expected:?} in {telem_row:?}"
        );
    }
    for obsolete in ["cache", "defer", "gfx:", "commands", "Goal ", "Gemini"] {
        assert!(!telem_row.contains(obsolete));
    }
    let usage = super::sheet_tests::current_usage(&app, (140, 40));
    assert!(
        usage.contains("Context 33% · Step cache 62%")
            && usage.contains("Defer off · Graphics kitty"),
        "{usage}"
    );
    assert!(
        telem_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Context))
    );
    check_model(&app, (140, 40));
    assert!(
        telem_spots
            .iter()
            .any(|spot| spot.intent == Intent::KeysPane),
        "missing KeysPane hotspot with telemetry at 140x40: {telem_row:?}"
    );
}

#[test]
fn compact_80x24_footer_preserves_keys_and_mandatory_safety_with_long_model_labels() {
    let mut app = saved_neon_session_app();
    let (auto_lines, auto_spots) = atelier::footer(&app, (80, 24), None);
    let auto_row = &auto_lines[1].text;
    assert_eq!(crate::terminal::cell_width(auto_row), 80, "{auto_row:?}");
    assert!(auto_row.contains("Approval: Auto"), "{auto_row:?}");
    assert!(
        !auto_row.contains("commands") && auto_row.contains("Sandboxed"),
        "{auto_row:?}"
    );
    check_model(&app, (80, 24));
    assert!(auto_row.contains("F1 Keys"), "{auto_row:?}");
    assert!(
        auto_spots
            .iter()
            .any(|spot| spot.intent == Intent::KeysPane),
        "missing KeysPane in 80x24 Auto Neon footer: {auto_row:?}"
    );
    assert!(
        !auto_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Models)),
        "duplicate Models hotspot on the footer: {auto_row:?}"
    );

    app.autonomy["effective"]["execution"] = json!("full_access");
    app.diagnostics = Some(json!({
        "context": {"total": 24_000, "limit": 200_000, "percent": 12.0},
    }));
    let (full_lines, full_spots) = atelier::footer(&app, (80, 24), None);
    let full_row = &full_lines[1].text;
    assert_eq!(crate::terminal::cell_width(full_row), 80, "{full_row:?}");
    for expected in [
        "Approval: Auto",
        "Full Access",
        "⌘ ? subagents >_ ? shells",
        "ctx 12%",
        "F1 Keys",
    ] {
        assert!(
            full_row.contains(expected),
            "missing {expected:?} in 80x24 Full Access footer: {full_row:?}"
        );
    }
    check_model(&app, (80, 24));
    let (expanded, _) = atelier::footer(&app, (140, 42), None);
    assert!(expanded[1].text.contains("Context ━───────── 12%"));
    for intent in [
        Intent::Team(crate::team::Filter::Agents, None),
        Intent::Team(crate::team::Filter::Shells, None),
        Intent::Run(Command::Agents),
        Intent::Run(Command::Approval),
        Intent::Run(Command::Sandbox),
        Intent::Run(Command::Context),
        Intent::KeysPane,
    ] {
        assert!(
            full_spots.iter().any(|spot| spot.intent == intent),
            "missing {intent:?} hotspot in 80x24 Full Access footer: {full_row:?}"
        );
    }

    app.autonomy["permissions"] = json!("manual");
    app.autonomy["effective"]["permissions"] = json!("manual");
    app.autonomy["goal"] = json!({"status": "active"});
    app.autonomy["effective"]["deferred"] = json!(true);
    app.diagnostics = Some(json!({
        "context": {"total": 170_000, "limit": 200_000, "percent": 85.0},
    }));
    let (mixed_lines, mixed_spots) = atelier::footer(&app, (80, 24), None);
    let mixed_row = &mixed_lines[1].text;
    assert_eq!(crate::terminal::cell_width(mixed_row), 80, "{mixed_row:?}");
    for expected in [
        "Approval: Mixed",
        "Full Access",
        "⌘ ? subagents >_ ? shells",
        "ctx 85%",
        "F1 Keys",
    ] {
        assert!(
            mixed_row.contains(expected),
            "missing {expected:?} in 80x24 Mixed Full Access footer: {mixed_row:?}"
        );
    }
    assert!(
        mixed_spots
            .iter()
            .any(|spot| spot.intent == Intent::KeysPane),
        "missing KeysPane in 80x24 Mixed Full Access footer: {mixed_row:?}"
    );

    let (mid_lines, mid_spots) = atelier::footer(&app, (100, 30), None);
    let mid_row = &mid_lines[1].text;
    assert_eq!(crate::terminal::cell_width(mid_row), 100, "{mid_row:?}");
    for expected in [
        "Approval: Mixed",
        "Full Access",
        "Context ━━━━━━━━━─ 85%",
        "F1 Keys",
    ] {
        assert!(
            mid_row.contains(expected),
            "missing {expected:?} in 100x30 footer: {mid_row:?}"
        );
    }
    assert!(
        !mid_spots
            .iter()
            .any(|spot| spot.intent == Intent::ToggleGraphics)
            && super::sheet_tests::current_usage(&app, (100, 30))
                .contains("Goal on · Defer on · Graphics kitty"),
        "missing details in Usage or duplicate graphics item at 100x30: {mid_row:?}"
    );
    assert!(
        mid_spots.iter().any(|spot| spot.intent == Intent::KeysPane),
        "missing KeysPane in 100x30 footer: {mid_row:?}"
    );

    app.updates = crate::updates::Updates::Available("1.2.3".into());
    let (update_lines, update_spots) = atelier::footer(&app, (32, 20), None);
    let update_row = &update_lines[1].text;
    assert!(update_row.contains("/update v1.2.3"), "{update_row:?}");
    assert!(
        update_spots
            .iter()
            .any(|spot| spot.intent == Intent::Run(Command::Update)),
        "missing Update hotspot at 32x20: {update_row:?}"
    );
}

#[test]
fn keys_the_user_bound_win_over_the_diff_and_board_shortcuts() {
    let size = (110, 50);
    for (letter, hidden, kept) in [
        ('r', "restore changes", "open review"),
        ('g', "open review", "restore changes"),
    ] {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_keys".into()),
        );
        app.apply_settings(crate::settings::Settings::with(
            serde_json::json!({"keybinds": {"help_show": letter.to_string()}}),
        ));
        app.run(crate::palette::Command::Diff);
        let screen = |app: &crate::session::App| {
            crate::view::frame(app, size)
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let shown = screen(&app);
        assert!(shown.contains("copy patch"), "{shown}");
        assert!(!shown.contains(hidden), "{letter}: {shown}");
        assert!(shown.contains(kept), "{letter}: {shown}");
        app.edit(Key::Char(letter), size);
        assert!(app.history.diff.is_none(), "{letter} kept the diff open");
        assert!(
            matches!(app.modal, crate::session::Modal::Help),
            "{letter} did not open help: {}",
            screen(&app)
        );
    }
}

#[test]
fn a_bound_r_runs_any_command_and_closes_diff_behind_its_help() {
    let size = (110, 50);
    for (command, help_open) in [("input_clear", false), ("help_show", true)] {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_keys".into()),
        );
        app.apply_settings(crate::settings::Settings::with(
            serde_json::json!({"keybinds": {command: "g"}}),
        ));
        assert!(matches!(app.edit(Key::Char('i'), size), Action::None));
        assert!(view::frame(&app, size).cursor.is_some());
        for letter in "note".chars() {
            app.edit(Key::Char(letter), size);
        }
        assert_eq!(app.draft.text(), "note");
        app.run(crate::palette::Command::Diff);
        if help_open {
            app.edit(Key::Char('?'), size);
        }
        app.edit(Key::Char('g'), size);
        assert!(
            app.history.diff.is_none(),
            "{command}: the diff stayed open"
        );
        if help_open {
            assert!(
                matches!(app.modal, crate::session::Modal::Help),
                "{command}"
            );
        } else {
            assert_eq!(app.draft.text(), "", "{command} did not run");
        }
    }
}

fn diff_app(bindings: serde_json::Value) -> crate::session::App {
    let mut app = crate::session::App::new(
        ycoding_client::Location {
            directory: "/landing".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_keys".into()),
    );
    app.apply_settings(crate::settings::Settings::with(
        serde_json::json!({ "keybinds": bindings }),
    ));
    app.run(crate::palette::Command::Diff);
    app
}

#[test]
fn an_unbound_r_or_g_closes_only_the_help_or_source_picker() {
    let size = (110, 50);
    for open in ['?', 'd'] {
        for letter in ['r', 'g'] {
            let mut app = diff_app(serde_json::json!({}));
            app.edit(Key::Char(open), size);
            assert!(
                app.history
                    .diff
                    .as_ref()
                    .is_some_and(|diff| diff.overlay_open())
            );
            assert!(matches!(
                app.edit(Key::Char(letter), size),
                crate::session::Action::None
            ));
            assert!(
                app.history
                    .diff
                    .as_ref()
                    .is_some_and(|diff| !diff.overlay_open()),
                "{open} {letter}"
            );
        }
    }
}

#[test]
fn a_bound_letter_whose_command_cannot_run_keeps_diff_and_says_why() {
    let size = (110, 50);
    for command in ["input_clear", "messages_redo"] {
        let mut app = diff_app(serde_json::json!({ command: "g" }));
        app.edit(Key::Char('g'), size);
        assert!(app.history.diff.is_some(), "{command} closed the diff");
        assert_eq!(app.draft.text(), "", "{command} typed its letter");
        let shown = crate::view::frame(&app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown.contains("cannot run now"), "{command}: {shown}");
    }
}
