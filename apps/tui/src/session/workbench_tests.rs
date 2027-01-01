use super::*;
use crate::{
    settings::Settings,
    testing::{self, Grid},
};

const WIDE: (usize, usize) = (168, 48);
const SMALL: (usize, usize) = (80, 24);

fn start(selection: Selection) -> App {
    let workspace = std::env::temp_dir()
        .join(random_hex().unwrap())
        .join("workbench");
    let mut app = App::new(
        Location {
            directory: workspace.to_string_lossy().into_owned(),
            workspace_id: None,
        },
        selection,
    );
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"animations":false}),
    ));
    app
}

fn home() -> App {
    start(Selection::Home)
}

fn opening() -> App {
    start(Selection::Exact(random_hex().unwrap()))
}

fn draw(app: &App, size: (usize, usize)) -> Grid {
    let frame = view::frame(app, size);
    if let Some((col, row)) = frame.cursor {
        assert!(
            usize::from(col) < size.0 && usize::from(row) < size.1,
            "caret {col},{row} outside {size:?}"
        );
    }
    let grid = testing::grid(&frame);
    assert_eq!((grid.width, grid.height), size);
    grid
}

fn cells(grid: &Grid, col: usize, row: usize, length: usize) -> String {
    grid.row(row)[col..col + length]
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[track_caller]
fn at(grid: &Grid, col: usize, row: usize, expected: &str) {
    assert_eq!(
        cells(grid, col, row, terminal::cell_width(expected)),
        expected,
        "at ({col},{row}) on {}×{}",
        grid.width,
        grid.height
    );
}

#[track_caller]
fn local(app: &mut App, key: Key, size: (usize, usize)) {
    let action = app.edit(key.clone(), size);
    assert!(
        matches!(action, Action::None),
        "{key:?} started external work or changed Session"
    );
}

fn type_text(app: &mut App, text: &str, size: (usize, usize)) {
    for ch in text.chars() {
        local(app, Key::Char(ch), size);
    }
}

fn tap(app: &mut App, col: usize, row: usize, size: (usize, usize)) {
    local(app, Key::MouseDown { col, row }, size);
    local(app, Key::Click { col, row }, size);
}

fn staged_conversation() -> App {
    let mut app = crate::browse::sample();
    app.bind_connection(app.location.clone(), "runtime");
    app.transcript.info["location"] = json!({"directory":app.location.directory});
    app.transcript.info["revert"] = json!({"messageID":"msg_1"});
    app.transcript.messages = vec![
        json!({"id":"msg_f","type":"user","text":"Earlier prompt"}),
        json!({"id":"msg_e","type":"assistant","content":[{"type":"text","text":"Earlier reply"}]}),
        json!({"id":"msg_1","type":"user","text":"Staged prompt"}),
        json!({"id":"msg_00","type":"assistant","content":[{"type":"text","text":"Staged reply"}]}),
        json!({"id":"msg_01","type":"user","text":"Later prompt"}),
    ];
    app
}

#[test]
fn staged_boundary_copy_last_obeys_transcript_order() {
    let mut app = staged_conversation();
    let Action::Clip(clip) = app.run(Command::CopyLast) else {
        panic!("expected the earlier reply");
    };
    assert_eq!(clip.text, "Earlier reply");
}

#[test]
fn staged_boundary_undo_reviews_only_the_preceding_prompt() {
    let mut app = staged_conversation();
    app.draft.insert("not sent");
    assert!(matches!(app.run(Command::Undo), Action::Undo(_)));
    for size in [SMALL, WIDE] {
        let text = draw(&app, size).rows().join("\n");
        assert!(text.contains("Earlier prompt"), "{text}");
        assert!(!text.contains("Later prompt"), "{text}");
    }
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.draft.text(), "not sent");
}

#[test]
fn staged_boundary_restore_lists_only_prior_turns() {
    for destination in ["restore", "undo"] {
        let mut app = staged_conversation();
        assert!(matches!(app.show_destination(destination), Action::None));
        for size in [SMALL, WIDE] {
            let text = draw(&app, size).rows().join("\n");
            assert!(text.contains("Earlier prompt"), "{text}");
            assert!(!text.contains("Staged prompt"), "{text}");
            assert!(!text.contains("Later prompt"), "{text}");
        }
    }
}

#[test]
fn staged_boundary_outside_the_window_does_not_select_a_later_row() {
    for command in [Command::Undo, Command::CopyLast] {
        let mut app = staged_conversation();
        app.transcript.messages.drain(..3);
        app.transcript.before = Some("before-staged".into());
        assert!(matches!(app.run(command), Action::Older));
        assert!(matches!(app.modal, Modal::None));
    }
}

#[test]
fn staged_boundary_undo_does_not_replace_new_work_on_acknowledgement() {
    let mut app = staged_conversation();
    app.draft.insert("unsent edits");
    crate::actions::settle(
        &mut app,
        "ses_palette_keyboard",
        crate::actions::Op::Undo("msg_f".into(), "Earlier prompt".into(), "msg_1".into()),
        Ok(json!({"data":{"messageID":"msg_f","files":[]}})),
    );
    assert_eq!(app.draft.text(), "unsent edits");
}

fn queued_conversation() -> App {
    let mut app = crate::browse::sample();
    app.bind_connection(app.location.clone(), "runtime");
    app.transcript.info["location"] = json!({"directory":app.location.directory});
    for text in ["first request", "second request", "third request"] {
        app.draft.insert(text);
        let _ = app.edit(Key::Enter, WIDE);
        assert!(app.draft.text().is_empty());
    }
    assert_eq!(app.local_submissions().count(), 3);
    app
}

#[test]
fn discard_one_draft_only_after_review_keeps_the_next_two_in_order() {
    let mut app = queued_conversation();
    let ids = app
        .local_submissions()
        .map(|s| s.id.clone())
        .collect::<Vec<_>>();
    app.draft.insert("draft four");
    assert!(matches!(app.show_destination("discard"), Action::None));
    local(&mut app, Key::Down, WIDE);
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(
        app.local_submissions()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        [&ids[1], &ids[2]]
    );
    assert_eq!(app.draft.text(), "draft four");
    assert_eq!(app.receipt.as_ref().unwrap().text(), "second request");
    assert!(app.submission(&ids[0]).is_none());
}

#[test]
fn discard_one_draft_slash_command_is_cancel_first_and_identifies_the_target() {
    let mut app = queued_conversation();
    app.draft.insert("/discard-send");
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(app.local_submissions().count(), 3);
    for size in [SMALL, WIDE] {
        let text = draw(&app, size).rows().join("\n");
        assert!(text.contains("first request"), "{text}");
        assert!(text.contains("▌ Cancel"), "{text}");
    }
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(app.local_submissions().count(), 3);
}

#[test]
fn discard_one_draft_never_moves_to_another_send_after_admission_starts() {
    let mut app = queued_conversation();
    assert!(matches!(app.show_destination("discard"), Action::None));
    local(&mut app, Key::Down, WIDE);
    app.receipt.as_mut().unwrap().state = SendState::Admitting;
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(app.local_submissions().count(), 3);
    assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Admitting);
}

#[test]
fn discard_one_draft_behind_an_inflight_send_leaves_it_and_the_following_draft_alone() {
    let mut app = queued_conversation();
    app.receipt.as_mut().unwrap().state = SendState::Admitting;
    assert!(matches!(app.show_destination("discard"), Action::None));
    local(&mut app, Key::Down, WIDE);
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(
        app.local_submissions()
            .map(Submission::text)
            .collect::<Vec<_>>(),
        ["first request", "third request"]
    );
    assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Admitting);
}

#[test]
fn the_index_and_work_area_share_the_handoff_grid_on_resize() {
    let landing = home();
    let mut app = opening();
    local(&mut app, Key::Function(4, false), WIDE);
    for (size, x, end, index) in [
        (WIDE, 37, 164, 33),
        ((220, 56), 43, 216, 39),
        ((119, 32), 29, 115, 25),
        ((119, 31), 4, 115, 0),
        ((118, 32), 4, 114, 0),
        ((111, 36), 4, 107, 0),
        ((110, 36), 2, 108, 0),
        (SMALL, 2, 78, 0),
        (WIDE, 37, 164, 33),
    ] {
        let grid = draw(&app, size);
        let fresh = draw(&landing, size);
        let pad = x - index;
        at(&fresh, pad, 1, "▚▞  YCoding");
        at(&fresh, pad, 2, &"─".repeat(end - pad));
        assert!(!fresh.rows().iter().any(|line| line.contains("WORKSPACE")));
        let title = if index == 0 {
            "▚▞ / Board"
        } else {
            "│◂  Workspace / Board"
        };
        at(&grid, x, 1, title);
        at(&grid, x, 2, &"─".repeat(end - x));
        let menu = if size.0 >= 110 {
            "F2  All screens"
        } else {
            "F2  Menu"
        };
        at(&grid, end - menu.len(), 1, menu);
        assert_eq!(
            grid.rows().iter().any(|line| line.contains("WORKSPACE")),
            index != 0,
            "{size:?}"
        );
        if index != 0 {
            at(&grid, 2, 0, "▄   ▄");
            at(&grid, 2, 1, "▀█ █▀");
            at(&grid, 4, 2, "▀");
            at(&grid, 9, 1, "YCoding");
            at(&grid, index - 8, 1, "+ New");
            assert_eq!(
                grid.row(0)[index - 1].bg,
                iocraft::Color::Rgb {
                    r: 18,
                    g: 19,
                    b: 25
                }
            );
            assert_eq!(
                grid.row(0)[index].bg,
                iocraft::Color::Rgb {
                    r: 13,
                    g: 14,
                    b: 19
                }
            );
        }
        at(&grid, end - 7, size.1 - 3, "F1 Keys");
        assert!(cells(&grid, x, size.1 - 2, end - x).trim().is_empty());
        let mut guide = opening();
        local(&mut guide, Key::Function(1, false), size);
        let lines = draw(&guide, size).rows();
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Chat") && line.contains("F3")),
            "{size:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Use arrows and Enter"))
        );
        assert!(!grid.rows().join("\n").contains("STARTER ACTIONS"));
    }
}

#[test]
fn the_y_and_landscape_are_still_and_distinct_from_text_and_actions() {
    let app = opening();
    let grid = draw(&app, WIDE);
    at(&grid, 157, 45, "F1 Keys");
    at(&grid, 149, 1, "F2  All screens");
    for (row, text) in [
        (14, "Chat"),
        (16, "Board"),
        (18, "Timeline"),
        (20, "Meetings"),
        (23, "Sessions"),
        (25, "Team & shells"),
        (27, "Files & artifacts"),
        (29, "Usage"),
        (32, "Settings"),
    ] {
        at(&grid, 6, row, text);
    }
    for (col, row, expected) in [
        (2, 0, (103, 215, 164)),
        (9, 1, (115, 227, 189)),
        (25, 1, (115, 227, 189)),
        (6, 16, (180, 182, 199)),
        (3, 12, (152, 153, 172)),
        (4, 4, (255, 197, 104)),
        (27, 4, (173, 204, 240)),
        (21, 5, (248, 244, 237)),
    ] {
        let (r, g, b) = expected;
        assert_eq!(
            grid.row(row)[col].fg,
            iocraft::Color::Rgb { r, g, b },
            "{col},{row}"
        );
    }
    at(&grid, 27, 4, "⢀");
    for (x, y) in [(4, 4), (27, 4), (21, 5)] {
        assert!(
            grid.row(y)[x]
                .symbol()
                .chars()
                .next()
                .is_some_and(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch)),
            "missing star or sun at {x}:{y}"
        );
    }
    at(&grid, 21, 5, "⣿");
    at(&grid, 30, 3, "⌃");
    let before = testing::encode(&view::frame(&app, WIDE), (0, 0, 33, 14));
    draw(&app, SMALL);
    let after = testing::encode(&view::frame(&app, WIDE), (0, 0, 33, 14));
    assert_eq!(before, after);
    assert!(app.draft.text().is_empty());
}

#[test]
fn the_finder_has_one_pointer_layer_and_keeps_the_underlying_draft() {
    for key in [
        Key::Function(2, false),
        Key::Ctrl('p'),
        Key::Char('/'),
        Key::Char(':'),
    ] {
        let mut app = opening();
        let id = app.id.clone();
        local(&mut app, Key::Char('i'), WIDE);
        type_text(&mut app, "Keep 🪁 this", WIDE);
        local(&mut app, Key::Escape, WIDE);
        local(&mut app, key, WIDE);
        let grid = draw(&app, WIDE);
        at(&grid, 43, 9, "ALL SCREENS");
        at(&grid, 115, 9, "157 / 157");
        at(&grid, 43, 12, "/  Search screens and components…");
        at(&grid, 43, 14, "Focus");
        at(&grid, 43, 15, "Board");
        at(&grid, 43, 16, "Timeline");
        at(&grid, 43, 17, "New session");
        at(
            &grid,
            43,
            39,
            "↑↓  Move    ↵  Open    PgDn  Page    Esc  Close",
        );
        let hits = view::hotspots(&app, WIDE);
        assert_eq!(hits.len(), 24);
        for (row, hit) in hits.iter().enumerate() {
            assert_eq!((hit.row, hit.cols.clone()), (14 + row, 41..126));
        }
        tap(&mut app, 6, 18, WIDE);
        assert!(!draw(&app, WIDE).rows()[1].contains("Workspace / Board"));
        at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
        type_text(&mut app, "sessionSkills", WIDE);
        let grid = draw(&app, WIDE);
        at(&grid, 117, 9, "1 / 157");
        at(&grid, 43, 14, "Session skills");
        local(&mut app, Key::Escape, WIDE);
        assert_eq!(app.id, id);
        assert_eq!(app.draft.text(), "Keep 🪁 this");
        assert!(!draw(&app, WIDE).rows().join("\n").contains("ALL SCREENS"));
    }
}

mod provider_selection {
    use super::*;
    use crate::{connect, services};

    const ACP: &str = "Antigravity ACP";
    const OAUTH: &str = "Antigravity OAuth";
    const CUSTOM: &str = "Custom OpenAI-compatible Endpoint";
    const IDS: &[&str] = &["openai", "anthropic", "openrouter"];
    const LOADED: &[&str] = &["OpenAI", "Anthropic", "OpenRouter", ACP, CUSTOM];

    fn open(pointer: bool) -> App {
        let mut app = opening();
        app.draft.insert("unsent");
        local(&mut app, Key::Function(2, false), WIDE);
        type_text(&mut app, "connect", WIDE);
        at(&draw(&app, WIDE), 43, 14, "Connect integration");
        let key = if pointer {
            local(&mut app, Key::MouseDown { col: 43, row: 14 }, WIDE);
            Key::Click { col: 43, row: 14 }
        } else {
            Key::Enter
        };
        let Action::Service(requests) = app.edit(key, WIDE) else {
            panic!("Connect integration did not request the registry");
        };
        assert!(matches!(
            requests.as_slice(),
            [services::Request::Connect(connect::Request::Load)]
        ));
        assert_eq!(app.workbench_id(), "connect");
        app
    }

    fn load(app: &mut App, ids: &[&str]) {
        let integrations = vec![
            json!({"id":"openai","methods":[{"type":"oauth","id":"chatgpt","label":"ChatGPT Plus/Pro"},{"type":"key"}],"connections":[]}),
            json!({"id":"anthropic","methods":[{"type":"key"}],"connections":[]}),
            json!({"id":"antigravity","methods":[{"type":"oauth","id":"google","label":"Google AI Ultra plan"}],"connections":[]}),
            json!({"id":"openrouter","methods":[{"type":"key"}],"connections":[]}),
        ];
        let ids = ids.iter().copied().map(String::from).collect();
        let response = connect::Response::Loaded(Ok((integrations, ids)));
        assert!(services::settle(app, services::Response::Connect(response)).is_none());
    }

    #[track_caller]
    fn registry(app: &App, options: &[&str], selected: &str) {
        let grid = draw(app, WIDE);
        at(&grid, 40, 6, "Provider registry");
        assert!(options.contains(&selected));
        for (i, &title) in options.iter().enumerate() {
            let y = 11 + i;
            at(&grid, 43, y, title);
            assert_eq!(
                grid.row(y)[38].symbol() == "▌",
                title == selected,
                "stripe on {title}, expected {selected}"
            );
            assert_eq!(grid.row(y)[43].bold, title == selected, "ink on {title}");
        }
        at(&grid, 42, 13 + options.len(), selected);
        at(&grid, 43, 15 + options.len(), "Manage accounts");
        assert_eq!(app.draft.text(), "unsent");
        assert!(!app.has_local_submissions());
        assert!(app.preferred_models.is_empty());
    }

    #[test]
    fn late_load_behind_the_finder_keeps_the_visible_service_and_card_before_resize() {
        for pointer in [false, true] {
            let mut app = open(pointer);
            registry(&app, &[ACP, CUSTOM], ACP);
            tap(&mut app, 149, 1, WIDE);
            at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
            local(&mut app, Key::Escape, WIDE);
            registry(&app, &[ACP, CUSTOM], ACP);
            tap(&mut app, 163, 1, WIDE);
            at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
            load(&mut app, IDS);
            at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
            local(&mut app, Key::Escape, WIDE);
            registry(&app, LOADED, ACP);
            let compact = draw(&app, SMALL);
            at(&compact, 3, 14, "▌");
            at(&compact, 8, 14, ACP);
            registry(&app, LOADED, ACP);
        }
    }

    #[test]
    fn enter_between_refresh_and_repaint_activates_the_last_visible_service() {
        let mut app = open(false);
        registry(&app, &[ACP, CUSTOM], ACP);
        load(&mut app, IDS);
        local(&mut app, Key::Enter, WIDE);
        let methods = draw(&app, WIDE);
        at(&methods, 40, 6, "Connect Antigravity ACP");
        at(&methods, 43, 11, "Subscription (agy CLI)");
    }

    #[test]
    fn a_catalog_ready_before_the_first_paint_keeps_the_initial_preference() {
        let mut app = open(false);
        load(&mut app, IDS);
        registry(&app, LOADED, "OpenAI");
        local(&mut app, Key::Enter, WIDE);
        let methods = draw(&app, WIDE);
        at(&methods, 40, 6, "Connect OpenAI");
        at(&methods, 43, 11, "ChatGPT Plus/Pro");
    }

    #[test]
    fn deliberate_movement_wins_even_if_the_next_paint_is_late() {
        for painted in [false, true] {
            let mut app = open(false);
            if painted {
                registry(&app, &[ACP, CUSTOM], ACP);
            }
            local(&mut app, Key::Down, WIDE);
            load(&mut app, IDS);
            registry(&app, LOADED, CUSTOM);
            local(&mut app, Key::Up, WIDE);
            local(&mut app, Key::Up, WIDE);
            load(&mut app, &["openai", "openrouter"]);
            registry(&app, &["OpenAI", "OpenRouter", ACP, CUSTOM], "OpenRouter");
        }
    }

    #[test]
    fn refresh_in_the_method_chooser_reanchors_the_parked_service_list() {
        let mut app = open(false);
        registry(&app, &[ACP, CUSTOM], ACP);
        local(&mut app, Key::Enter, WIDE);
        at(&draw(&app, WIDE), 40, 6, "Connect Antigravity ACP");
        load(&mut app, IDS);
        at(&draw(&app, WIDE), 40, 6, "Connect Antigravity ACP");
        local(&mut app, Key::Escape, WIDE);
        registry(&app, LOADED, ACP);
    }

    #[test]
    fn acp_and_oauth_remain_distinct_when_other_providers_arrive() {
        let mut app = open(false);
        load(&mut app, &["antigravity"]);
        registry(&app, &[ACP, OAUTH, CUSTOM], ACP);
        local(&mut app, Key::Down, WIDE);
        registry(&app, &[ACP, OAUTH, CUSTOM], OAUTH);
        load(&mut app, &["openai", "antigravity"]);
        registry(&app, &["OpenAI", ACP, OAUTH, CUSTOM], OAUTH);
        local(&mut app, Key::Up, WIDE);
        registry(&app, &["OpenAI", ACP, OAUTH, CUSTOM], ACP);
        load(&mut app, IDS);
        registry(&app, LOADED, ACP);
    }

    #[test]
    fn filtered_focus_survives_a_higher_ranked_match_then_falls_back_when_removed() {
        let mut app = open(false);
        type_text(&mut app, "openai", WIDE);
        registry(&app, &[CUSTOM], CUSTOM);
        load(&mut app, IDS);
        registry(&app, &["OpenAI", CUSTOM], CUSTOM);
        at(&draw(&app, WIDE), 43, 9, "openai");
        local(&mut app, Key::Up, WIDE);
        registry(&app, &["OpenAI", CUSTOM], "OpenAI");
        load(&mut app, &["anthropic"]);
        registry(&app, &[CUSTOM], CUSTOM);
    }

    #[test]
    fn a_disappearing_second_match_selects_the_only_remaining_service() {
        let mut app = open(false);
        load(&mut app, &["antigravity"]);
        type_text(&mut app, "antigravity", WIDE);
        local(&mut app, Key::Down, WIDE);
        registry(&app, &[ACP, OAUTH], OAUTH);
        load(&mut app, IDS);
        registry(&app, &[ACP], ACP);
    }

    #[test]
    fn the_last_match_disappearing_leaves_no_card_or_enter_target_until_recovery() {
        let mut app = open(false);
        load(&mut app, &["antigravity"]);
        type_text(&mut app, "antigravity oauth", WIDE);
        registry(&app, &[OAUTH], OAUTH);
        load(&mut app, IDS);
        local(&mut app, Key::Enter, WIDE);
        let empty = draw(&app, WIDE);
        at(&empty, 43, 9, "antigravity oauth");
        at(&empty, 43, 11, "No results found");
        assert!(
            !empty
                .rows()
                .iter()
                .any(|line| line.contains("Manage accounts"))
        );
        load(&mut app, &["antigravity"]);
        registry(&app, &[OAUTH], OAUTH);
    }
}

#[test]
fn a_miss_does_not_activate_the_first_screen_and_recovers_with_backspace() {
    let mut app = home();
    local(&mut app, Key::Function(2, false), SMALL);
    type_text(&mut app, "quota🪁", SMALL);
    local(&mut app, Key::Enter, SMALL);
    let grid = draw(&app, SMALL);
    at(&grid, 6, 3, "ALL SCREENS");
    at(&grid, 67, 3, "0 / 157");
    at(&grid, 6, 9, "No match. Try a shorter name.");
    assert!(view::hotspots(&app, SMALL).is_empty());
    local(&mut app, Key::Backspace, SMALL);
    let grid = draw(&app, SMALL);
    at(&grid, 6, 8, "Provider quotas");
    assert_eq!(view::hotspots(&app, SMALL).len(), 1);
    local(&mut app, Key::Escape, SMALL);
    at(&draw(&app, SMALL), 2, 1, "▚▞  YCoding");
    assert!(app.draft.text().is_empty());
}

#[test]
fn the_same_open_session_owns_chat_board_timeline_and_their_back_path() {
    let mut app = opening();
    let id = app.id.clone();
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "Keep this", WIDE);
    local(&mut app, Key::Escape, WIDE);
    for (key, name, selected) in [(4, "Board", 16), (5, "Timeline", 18)] {
        local(&mut app, Key::Function(key, false), WIDE);
        let grid = draw(&app, WIDE);
        at(&grid, 37, 1, &format!("│◂  Workspace / {name}"));
        at(&grid, 1, selected, "▌");
        assert_eq!(
            grid.row(selected)[6].bg,
            iocraft::Color::Rgb {
                r: 38,
                g: 40,
                b: 53
            }
        );
        assert_eq!(
            grid.row(selected)[1].fg,
            iocraft::Color::Rgb {
                r: 115,
                g: 227,
                b: 189
            }
        );
        assert!(view::frame(&app, WIDE).cursor.is_none());
        assert_eq!(app.id, id);
        assert_eq!(app.draft.text(), "Keep this");
    }
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 37, 1, "│◂  Workspace / Board");
    local(&mut app, Key::Function(3, false), WIDE);
    at(&draw(&app, WIDE), 1, 14, "▌");
    local(&mut app, Key::Enter, WIDE);
    assert!(view::frame(&app, WIDE).cursor.is_some());
    assert_eq!(app.id, id);
    assert_eq!(app.draft.text(), "Keep this");
}

#[test]
fn the_finder_keys_scroll_and_activate_the_visible_row_after_resize() {
    let mut app = opening();
    local(&mut app, Key::Function(2, false), WIDE);
    local(&mut app, Key::PageDown, WIDE);
    let grid = draw(&app, WIDE);
    at(&grid, 43, 26, "Archived sessions");
    at(&grid, 41, 26, "▌");
    local(&mut app, Key::PageUp, WIDE);
    local(
        &mut app,
        Key::Wheel {
            up: false,
            row: 14,
            col: 55,
        },
        WIDE,
    );
    let grid = draw(&app, SMALL);
    at(&grid, 4, 9, "▌ Board");
    local(&mut app, Key::Enter, SMALL);
    at(&draw(&app, SMALL), 2, 1, "▚▞ / Board");
    local(&mut app, Key::Function(2, false), SMALL);
    type_text(&mut app, "timeline", SMALL);
    at(&draw(&app, SMALL), 6, 8, "Timeline");
    tap(&mut app, 75, 8, SMALL);
    at(&draw(&app, SMALL), 2, 1, "▚▞ / Timeline");
    assert!(app.draft.text().is_empty());
}

#[test]
fn a_replaced_row_or_changed_layer_cannot_inherit_a_press() {
    let mut app = opening();
    draw(&app, WIDE);
    local(&mut app, Key::MouseDown { col: 6, row: 18 }, WIDE);
    local(&mut app, Key::Function(2, false), WIDE);
    draw(&app, WIDE);
    local(&mut app, Key::Click { col: 43, row: 15 }, WIDE);
    at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
    local(&mut app, Key::MouseDown { col: 43, row: 14 }, WIDE);
    type_text(&mut app, "timeline", WIDE);
    local(&mut app, Key::Click { col: 43, row: 14 }, WIDE);
    at(&draw(&app, WIDE), 43, 14, "Timeline");
    local(&mut app, Key::MouseDown { col: 43, row: 14 }, WIDE);
    local(&mut app, Key::MouseDrag { col: 44, row: 14 }, WIDE);
    local(&mut app, Key::Click { col: 43, row: 14 }, WIDE);
    at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
    local(&mut app, Key::MouseDown { col: 43, row: 14 }, WIDE);
    draw(&app, SMALL);
    local(&mut app, Key::Click { col: 43, row: 8 }, SMALL);
    at(&draw(&app, SMALL), 6, 3, "ALL SCREENS");
    tap(&mut app, 43, 8, SMALL);
    at(&draw(&app, SMALL), 2, 1, "▚▞ / Timeline");
    assert!(app.draft.text().is_empty());
}

#[test]
fn the_activity_cutoffs_resize_the_chat_not_the_draft_or_its_controls() {
    let mut app = opening();
    for (size, left, send, rail) in [
        ((153, 38), 39, 140, None),
        ((154, 37), 39, 140, None),
        ((154, 38), 34, 110, Some(118)),
        (WIDE, 37, 121, Some(129)),
        (SMALL, 2, 74, None),
        (WIDE, 37, 121, Some(129)),
    ] {
        let grid = draw(&app, size);
        let y = size.1 - 8;
        at(&grid, left, y, "▌  ❯  Message YCoding…");
        at(&grid, send, y, "↵");
        at(&grid, left + 3, y + 2, "+ Attach   ◉ Voice   ⋯ Tools");
        for row in y - 1..=y + 3 {
            assert_eq!(
                grid.row(row)[left].bg,
                iocraft::Color::Rgb {
                    r: 24,
                    g: 25,
                    b: 34
                },
                "{size:?}"
            );
        }
        assert_eq!(
            grid.rows().iter().any(|s| s.contains("TEAM")),
            rail.is_some(),
            "{size:?}"
        );
        if let Some(rail) = rail {
            at(&grid, rail, 15, "TEAM");
            assert_eq!(
                grid.row(3)[rail - 2].bg,
                iocraft::Color::Rgb {
                    r: 18,
                    g: 19,
                    b: 25
                }
            );
        }
        let shown = grid.rows().join("\n");
        for placeholder in [
            "Testing",
            "Esc  Stop",
            "18 / 24",
            "32% ctx",
            "$12.04",
            "0% ctx",
            "Session deletion",
            "YMinutes",
            "Voice capture",
            "Preview only",
        ] {
            assert!(
                !shown.contains(placeholder),
                "{size:?} invented {placeholder}"
            );
        }
        assert!(view::frame(&app, size).cursor.is_none());
    }
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"session":{"sidebar":"hide"}}),
    ));
    let grid = draw(&app, WIDE);
    at(&grid, 149, 40, "↵");
    assert!(!grid.rows().iter().any(|s| s.contains("TEAM")));
    assert!(app.draft.text().is_empty());
}

#[test]
fn compose_keeps_unicode_and_escapes_each_layer_once() {
    let mut app = opening();
    local(&mut app, Key::Char('i'), WIDE);
    assert_eq!(view::frame(&app, WIDE).cursor, Some((43, 40)));
    type_text(&mut app, "cafe\u{301}🪁", WIDE);
    assert_eq!(view::frame(&app, WIDE).cursor, Some((49, 40)));
    local(&mut app, Key::Backspace, WIDE);
    local(&mut app, Key::Backspace, WIDE);
    type_text(&mut app, "?:/i", WIDE);
    local(&mut app, Key::Newline, SMALL);
    local(&mut app, Key::Paste("สวัสดี\nEnglish".to_string()), SMALL);
    let expected = "caf?:/i\nสวัสดี\nEnglish";
    assert_eq!(app.draft.text(), expected);
    let cursor = view::frame(&app, SMALL).cursor.unwrap();
    local(&mut app, Key::Function(2, false), SMALL);
    type_text(&mut app, "office", SMALL);
    at(&draw(&app, SMALL), 6, 8, "Office");
    local(&mut app, Key::Escape, SMALL);
    assert_eq!(view::frame(&app, SMALL).cursor, Some(cursor));
    assert_eq!(app.draft.text(), expected);
    local(&mut app, Key::Escape, SMALL);
    assert!(view::frame(&app, SMALL).cursor.is_none());
    local(&mut app, Key::Repeat(Box::new(Key::Escape)), SMALL);
    assert_eq!(app.draft.text(), expected);
    local(&mut app, Key::Enter, WIDE);
    assert_eq!(app.draft.text(), expected);
    assert!(view::frame(&app, WIDE).cursor.is_some());
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Char('!'), WIDE);
    assert_eq!(app.draft.text(), format!("{expected}!"));
}

#[test]
fn restored_and_explicitly_parked_drafts_have_distinct_submit_keys() {
    for mut app in [home(), opening()] {
        app.draft.insert("a🪁\nsecond");
        local(&mut app, Key::Up, SMALL);
        assert_eq!(app.draft.cursor(), "a🪁".len());
        local(&mut app, Key::Char('i'), SMALL);
        assert_eq!(app.draft.text(), "a🪁i\nsecond");
        let cursor = view::frame(&app, SMALL).cursor.expect("restored draft");
        local(&mut app, Key::Escape, SMALL);
        assert_eq!(view::frame(&app, SMALL).cursor, None);
        local(&mut app, Key::Char('/'), SMALL);
        at(&draw(&app, SMALL), 6, 3, "ALL SCREENS");
        local(&mut app, Key::Escape, SMALL);
        local(&mut app, Key::Enter, SMALL);
        assert_eq!(view::frame(&app, SMALL).cursor, Some(cursor));
        assert!(!app.has_local_submissions());
        let prompt = match app.edit(Key::Enter, SMALL) {
            Action::Send(prompt) | Action::Create(Some(prompt)) => prompt,
            _ => panic!("an active draft must send once"),
        };
        assert_eq!(prompt.text, "a🪁i\nsecond");
        assert_eq!(app.local_submissions().count(), 1);
        assert!(app.draft.text().is_empty());
        local(&mut app, Key::Repeat(Box::new(Key::Enter)), SMALL);
        assert_eq!(app.local_submissions().count(), 1);
    }
}

#[test]
fn switching_sessions_restores_the_editor_and_a_parked_draft_without_sending_either() {
    let mut app = opening();
    let first = app.id.clone().unwrap();
    local(&mut app, Key::Paste("one 🪁".into()), SMALL);
    app.draft.attach(vec![crate::clipboard::File {
        name: "sample.png".into(),
        mime: "image/png",
        bytes: vec![1, 2, 3],
    }]);
    let files = app.draft.attachments();
    let content = app.draft.text();
    let cursor = view::frame(&app, SMALL).cursor.expect("visible editor");
    app.switch("ses_second".into());
    local(&mut app, Key::Paste("keep this".into()), SMALL);
    local(&mut app, Key::Escape, SMALL);
    app.switch(first.clone());
    assert_eq!(view::frame(&app, SMALL).cursor, Some(cursor));
    assert_eq!(app.draft.text(), content);
    assert_eq!(app.draft.attachments(), files);
    local(&mut app, Key::Char('!'), SMALL);
    app.switch("ses_second".into());
    assert_eq!(view::frame(&app, SMALL).cursor, None);
    local(&mut app, Key::Enter, SMALL);
    assert!(view::frame(&app, SMALL).cursor.is_some());
    assert_eq!(app.draft.text(), "keep this");
    assert!(!app.has_local_submissions());
    app.switch(first);
    assert_eq!(app.draft.text(), format!("{content}!"));
    assert_eq!(app.draft.attachments(), files);
    assert!(!app.has_local_submissions());
}

#[test]
fn escape_parks_live_typing_before_stopping_only_the_foreground_run() {
    let mut app = work();
    local(&mut app, Key::Paste("next draft".into()), SMALL);
    local(&mut app, Key::Escape, SMALL);
    assert!(view::frame(&app, SMALL).cursor.is_none());
    local(&mut app, Key::Repeat(Box::new(Key::Escape)), SMALL);
    local(&mut app, Key::Function(4, false), SMALL);
    local(&mut app, Key::Escape, SMALL);
    assert!(
        matches!(app.edit(Key::Escape, SMALL), Action::Control(Identity::Interrupt(id), call, _) if app.id.as_ref()==Some(&id) && call.operation=="session.interrupt")
    );
    assert_eq!(app.draft.text(), "next draft");
    assert!(!app.has_local_submissions());
}

#[test]
fn closing_find_from_the_screen_list_keeps_the_result_in_chat() {
    let mut app = crate::browse::sample();
    local(&mut app, Key::Function(4, false), SMALL);
    local(&mut app, Key::Function(2, false), SMALL);
    type_text(&mut app, "Find in conversation", SMALL);
    local(&mut app, Key::Enter, SMALL);
    assert!(
        draw(&app, SMALL)
            .rows()
            .join("\n")
            .contains("Search messages")
    );
    local(&mut app, Key::Enter, SMALL);
    type_text(&mut app, "Answer 2", SMALL);
    let before = draw(&app, SMALL).rows();
    let row = before
        .iter()
        .position(|line| line.contains("Answer 2 line 1"))
        .unwrap_or_else(|| panic!("{}", before.join("\n")));
    local(&mut app, Key::Escape, SMALL);
    assert_eq!(draw(&app, SMALL).rows()[row], before[row]);
    assert_eq!(view::frame(&app, SMALL).cursor, Some((8, 16)));
    local(&mut app, Key::Char('i'), SMALL);
    assert_eq!(app.draft.text(), "i");
    assert!(!app.has_local_submissions());
}

#[test]
fn closing_commands_returns_to_the_shortcut_settings_that_opened_them() {
    let mut app = opening();
    local(&mut app, Key::Function(2, false), WIDE);
    type_text(&mut app, "setshortcuts", WIDE);
    local(&mut app, Key::Enter, WIDE);
    let before = draw(&app, WIDE).rows();
    assert!(before.join("\n").contains("Search commands"));
    local(&mut app, Key::Enter, WIDE);
    assert!(matches!(app.modal, Modal::Commands(_)));
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(draw(&app, WIDE).rows(), before);
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 1, 14, "▌");
}

#[test]
fn a_short_window_shows_a_whole_attachment_and_its_label_or_neither() {
    for mut app in [home(), opening()] {
        app.pictures.cell_px = (2, 2);
        app.draft.attach(vec![crate::clipboard::File {
            name: "red.png".into(),
            mime: "image/png",
            bytes: include_bytes!("../../../core/src/resources/image/small.png").to_vec(),
        }]);
        for height in [12, 13, 14, 15, 16, 17, 18, 24, 30] {
            let frame = view::frame(&app, (80, height));
            let images = frame
                .lines
                .iter()
                .filter(|row| !row.images.is_empty())
                .count();
            let label = frame
                .lines
                .iter()
                .position(|line| line.text.contains("1 red.png"));
            if let Some(label) = label {
                assert!(height > 12);
                assert_eq!(images, crate::pictures::THUMB_ROWS, "{height}");
                assert!(
                    frame.lines[label - images..label]
                        .iter()
                        .all(|row| !row.images.is_empty())
                );
                assert!(frame.lines[label + 2].text.contains("[Image 1]"));
            } else {
                assert_eq!(images, 0, "{height}");
                assert!(height < 24);
            }
        }
    }
}

#[test]
fn a_compact_completion_never_paints_the_chrome_or_the_editor() {
    for mut app in [home(), opening()] {
        local(&mut app, Key::Char('i'), SMALL);
        let before = draw(&app, SMALL).rows();
        let (x, y) = view::frame(&app, SMALL).cursor.unwrap();
        type_text(&mut app, "/", SMALL);
        let shown = draw(&app, SMALL).rows();
        assert_eq!(before[..4], shown[..4]);
        assert_eq!(before[20..], shown[20..]);
        assert!(
            shown[4..usize::from(y) - 1]
                .iter()
                .any(|row| row.contains("/ COMMANDS"))
        );
        assert_eq!(view::frame(&app, SMALL).cursor, Some((x + 1, y)));
        at(&draw(&app, SMALL), usize::from(x), usize::from(y), "/");
        local(&mut app, Key::Down, SMALL);
        local(&mut app, Key::Ctrl('p'), SMALL);
        assert!(!app.finder_open());
        assert!(app.slash.is_some());
        local(&mut app, Key::Escape, SMALL);
        assert!(app.slash.is_none() && app.completion.is_none());
        assert!(app.editing_draft());
        assert_eq!(app.draft.text(), "/");
        assert_eq!(app.draft.cursor(), 1);
        let dismissed = draw(&app, SMALL);
        assert!(!dismissed.rows().join("\n").contains("/ COMMANDS"));
        at(&dismissed, usize::from(x), usize::from(y), "/");
        assert_eq!(view::frame(&app, SMALL).cursor, Some((x + 1, y)));
        local(&mut app, Key::Escape, SMALL);
        assert!(!app.editing_draft());
        assert_eq!(view::frame(&app, SMALL).cursor, None);
        assert_eq!(app.draft.text(), "/");
        assert!(!app.has_unsent_submissions());
    }
}

#[test]
fn closing_commands_or_more_on_a_sheet_does_not_leave_the_sheet() {
    let mut app = opening();
    local(&mut app, Key::Function(4, false), WIDE);
    local(&mut app, Key::Ctrl('x'), WIDE);
    local(&mut app, Key::Char('/'), WIDE);
    assert!(draw(&app, WIDE).rows().join("\n").contains("Commands"));
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 37, 1, "│◂  Workspace / Board");
    local(&mut app, Key::Function(10, false), WIDE);
    assert!(draw(&app, WIDE).rows().join("\n").contains("More tools"));
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 37, 1, "│◂  Workspace / Board");
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 1, 14, "▌");
}

#[test]
fn the_compact_composer_and_finder_use_the_cells_they_paint() {
    let mut app = opening();
    let grid = draw(&app, SMALL);
    at(&grid, 70, 1, "F2  Menu");
    at(&grid, 2, 16, "▌  ❯  Message YCoding…");
    at(&grid, 71, 21, "F1 Keys");
    assert!(cells(&grid, 0, 22, 80).trim().is_empty());
    tap(&mut app, 8, 16, SMALL);
    assert_eq!(view::frame(&app, SMALL).cursor, Some((8, 16)));
    type_text(&mut app, "hello", SMALL);
    tap(&mut app, 10, 16, SMALL);
    local(&mut app, Key::Char('!'), SMALL);
    assert_eq!(app.draft.text(), "he!llo");
    tap(&mut app, 77, 1, SMALL);
    at(&draw(&app, SMALL), 6, 3, "ALL SCREENS");
    local(&mut app, Key::Escape, SMALL);
    assert_eq!(view::frame(&app, SMALL).cursor, Some((11, 16)));
    local(&mut app, Key::Escape, SMALL);
    tap(&mut app, 2, 22, SMALL);
    assert!(
        view::frame(&app, SMALL).cursor.is_none(),
        "retired control still hot"
    );
    tap(&mut app, 2, 16, SMALL);
    assert_eq!(app.draft.text(), "he!llo");
    assert!(view::frame(&app, SMALL).cursor.is_some());
}

#[test]
fn remapping_the_board_and_finder_moves_the_hints_and_the_dispatch_together() {
    let mut app = opening();
    app.apply_settings(Settings::with(
        json!({"keybinds":{"view_board":"f11", "command_list":"f12"}}),
    ));
    let grid = draw(&app, WIDE);
    at(&grid, 27, 16, "F11");
    at(&grid, 148, 1, "F12  All screens");
    local(&mut app, Key::Function(4, false), WIDE);
    at(&draw(&app, WIDE), 1, 14, "▌");
    local(&mut app, Key::Function(11, false), WIDE);
    at(&draw(&app, WIDE), 1, 16, "▌");
    local(&mut app, Key::Function(12, false), WIDE);
    at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
    local(&mut app, Key::Escape, WIDE);
    tap(&mut app, 28, 16, WIDE);
    at(&draw(&app, WIDE), 37, 1, "│◂  Workspace / Board");
    assert!(app.draft.text().is_empty());
}

#[test]
fn question_marks_and_edit_history_belong_only_to_the_active_editor() {
    for view in [3, 4, 5] {
        let mut app = opening();
        local(&mut app, Key::Function(view, false), SMALL);
        local(&mut app, Key::Char('i'), SMALL);
        type_text(&mut app, "why?", SMALL);
        assert_eq!(app.draft.text(), "why?");
        assert!(view::frame(&app, SMALL).cursor.is_some());
        local(&mut app, Key::Ctrl('-'), SMALL);
        assert_eq!(app.draft.text(), "why");
        local(&mut app, Key::Escape, SMALL);
        local(&mut app, Key::Ctrl('.'), SMALL);
        local(&mut app, Key::Ctrl('-'), SMALL);
        assert_eq!(app.draft.text(), "why");
        assert!(view::frame(&app, SMALL).cursor.is_none());
        local(&mut app, Key::Char('i'), SMALL);
        local(&mut app, Key::Ctrl('.'), SMALL);
        assert_eq!(app.draft.text(), "why?");
        assert!(!app.has_local_submissions());
    }
}

#[test]
fn panel_controls_keep_their_own_targets_during_sessions_search() {
    use crate::{atelier::Intent, rail::Panel};
    for (view, label) in [(3, "Changes ‹"), (5, "Inspector ‹")] {
        let mut app = work();
        app.set_terminal_width(WIDE.0);
        local(&mut app, Key::Function(view, false), WIDE);
        let check = |app: &App, size, label: &str, panel| {
            let header = &draw(app, size).rows()[1];
            let prefix = header
                .split_once(label)
                .unwrap_or_else(|| panic!("{label}: {header}"))
                .0;
            let col = terminal::cell_width(prefix);
            let hits = view::hotspots(app, size);
            let target = hits
                .iter()
                .find(|spot| spot.row == 1 && spot.cols.start == col)
                .unwrap();
            assert_eq!(target.intent, Intent::Panel(panel));
            assert_eq!(target.cols.len(), terminal::cell_width(label));
            col
        };
        check(&app, (119, 32), "Panels ▾", Panel::Menu);
        check(&app, (120, 32), "Sessions ›", Panel::Sessions);
        check(&app, WIDE, label, Panel::Evidence);
        assert!(matches!(
            app.edit(Key::Function(6, true), WIDE),
            Action::List
        ));
        type_text(&mut app, "find?", WIDE);
        assert!(
            draw(&app, WIDE)
                .rows()
                .iter()
                .any(|row| row.contains("find?"))
        );
        let close = check(&app, WIDE, "Sessions ‹", Panel::Sessions);
        tap(&mut app, close, 1, WIDE);
        check(&app, WIDE, "Sessions ›", Panel::Sessions);
        assert!(matches!(
            app.edit(Key::Function(6, true), WIDE),
            Action::List
        ));
        local(&mut app, Key::Function(7, false), WIDE);
        let close = check(&app, WIDE, &label.replace('‹', "›"), Panel::Evidence);
        tap(&mut app, close, 1, WIDE);
        check(&app, WIDE, label, Panel::Evidence);
        assert!(app.draft.text().is_empty());
    }
}

#[test]
fn update_stays_actionable_alongside_full_access_and_an_unsent_draft() {
    for size in [(32, 20), SMALL, WIDE] {
        let mut app = opening();
        app.autonomy = json!({"effective":{"execution":"full_access", "permissions":"manual", "answers":"auto", "guardrails":"auto"}});
        app.updates = crate::updates::Updates::Available("1.2.3".into());
        app.draft.insert("unsent");
        let grid = draw(&app, size);
        let rows = grid.rows();
        let label = "/update v1.2.3";
        let text = rows.join("\n");
        assert!(text.contains("Full Access"), "{text}");
        assert_eq!(text.matches(label).count(), 1, "{text}");
        let row = if size.1 == 20 { 18 } else { size.1 - 3 };
        let lead = rows[row].split_once(label).unwrap().0;
        let col = terminal::cell_width(lead);
        tap(&mut app, col + label.len() - 1, row, size);
        assert!(matches!(app.modal, Modal::Update(_)));
        assert_eq!(app.draft.text(), "unsent");
        assert!(!app.has_local_submissions());
    }
}

#[test]
fn the_guide_and_meetings_are_destinations_not_immediate_operations() {
    for (key, title) in [
        (Key::Function(1, false), "Keyboard guide"),
        (Key::Char('?'), "Keyboard guide"),
        (Key::Function(6, false), "Meetings"),
    ] {
        let mut app = opening();
        let id = app.id.clone();
        local(&mut app, Key::Char('i'), WIDE);
        type_text(&mut app, "keep", WIDE);
        local(&mut app, Key::Escape, WIDE);
        local(&mut app, key, WIDE);
        let grid = draw(&app, WIDE);
        assert!(
            grid.rows()[1].contains(title),
            "expected {title} in {}",
            grid.rows()[1]
        );
        local(&mut app, Key::Escape, WIDE);
        at(&draw(&app, WIDE), 1, 14, "▌");
        assert_eq!(app.draft.text(), "keep");
        assert_eq!(app.id, id);
    }
}

#[test]
fn no_session_means_finding_sensitive_destinations_cannot_take_an_action() {
    for (id, title) in [
        ("approve", "Allow this edit?"),
        ("guard", "Guardrail review"),
        ("delete", "Delete session permanently?"),
        ("unlink", "Remove from workspace?"),
        ("pair", "Pair a device"),
        ("update", "Update YCoding"),
        ("stop", "Stop this task?"),
        ("exit", "Leave YCoding?"),
        ("source", "Audio source"),
    ] {
        let mut app = home();
        local(&mut app, Key::Function(2, false), WIDE);
        type_text(&mut app, id, WIDE);
        at(&draw(&app, WIDE), 43, 14, title);
        match app.edit(Key::Enter, WIDE) {
            Action::List if matches!(id, "approve" | "guard" | "delete" | "unlink" | "stop") => {
                let grid = draw(&app, WIDE);
                assert!(
                    grid.rows()
                        .iter()
                        .any(|row| row.contains("Choose a Session")),
                    "{id} must explain the required target"
                );
            }
            Action::None => {
                let grid = draw(&app, WIDE);
                assert!(
                    grid.rows().iter().any(|row| row.contains(title)),
                    "expected {title} after choosing {id}"
                );
            }
            _ => panic!("opening {id} triggered an operation"),
        }
        let grid = draw(&app, WIDE);
        assert!(
            !grid.rows().iter().any(|row| row.contains("ALL SCREENS")),
            "{id} remained in finder"
        );
        local(&mut app, Key::Escape, WIDE);
        at(&draw(&app, WIDE), 4, 1, "▚▞  YCoding");
        assert!(app.id.is_none());
        assert!(app.draft.text().is_empty());
    }
}

#[test]
fn the_home_chat_shortcuts_require_an_explicit_session_and_cancel_without_effect() {
    for (name, number) in [("Focus", 3), ("Board", 4), ("Timeline", 5)] {
        for use_finder in [true, false] {
            let mut app = home();
            local(&mut app, Key::Char('i'), WIDE);
            type_text(&mut app, "park me", WIDE);
            local(&mut app, Key::Escape, WIDE);
            let key = if use_finder {
                local(&mut app, Key::Function(2, false), WIDE);
                type_text(&mut app, name, WIDE);
                at(&draw(&app, WIDE), 43, 14, name);
                Key::Enter
            } else {
                Key::Function(number, false)
            };
            assert!(
                matches!(app.edit(key, WIDE), Action::List),
                "{name}: expected the Session picker"
            );
            let grid = draw(&app, WIDE);
            assert!(
                grid.rows()
                    .iter()
                    .any(|row| row.contains("Choose a Session")),
                "missing explicit target for {name}"
            );
            assert!(app.id.is_none());
            local(&mut app, Key::Escape, WIDE);
            at(&draw(&app, WIDE), 4, 1, "▚▞  YCoding");
            assert!(app.id.is_none());
            assert_eq!(app.draft.text(), "park me");
        }
    }
}

#[compio::test]
async fn home_list_coalesces_pending_reads_and_keeps_editor_focus() {
    let (client, mut peer) = testing::peer().await;
    let mut jobs = JoinSet::new();
    let mut selected = opening();
    selected.bind_connection(selected.location.clone(), client.source_epoch());
    selected.online = true;
    let now = Instant::now();
    read_due_sessions(
        &mut LiveState::initial(&selected),
        &mut jobs,
        &client,
        &mut selected,
        now,
    );
    assert!(
        jobs.is_empty(),
        "no Home scan on an explicit Session launch"
    );

    let mut app = home();
    app.bind_connection(app.location.clone(), client.source_epoch());
    app.online = true;
    app.fresh = true;
    let mut state = LiveState::initial(&app);
    read_due_sessions(&mut state, &mut jobs, &client, &mut app, now);
    assert_eq!(jobs.tasks.len(), 1, "one cold Home read before any input");
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "keep my draft", WIDE);
    let caret = view::frame(&app, WIDE).cursor.expect("Home editor");
    for (tick, size) in (1..).zip([WIDE, SMALL, WIDE]) {
        let text = draw(&app, size).rows().join("\n");
        assert!(text.contains("Loading recent Sessions…"));
        assert!(text.contains("keep my draft"));
        read_due_sessions(&mut state, &mut jobs, &client, &mut app, now + PACE * tick);
    }
    assert_eq!(jobs.tasks.len(), 1, "one pending Home read");
    let root = json!({
        "id":"ses_recent", "title":"Pine crossing", "projectID":"prj_home", "scope":"bound",
        "location":{"directory":app.location.directory}, "time":{"created":1,"updated":1},
        "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}
    });
    let response = json!({"data":{"data":[root],"cursor":{"next":"older"}}});
    let (op, input) = timeout(Duration::from_secs(3), peer.answer(response))
        .await
        .unwrap();
    assert_eq!(op, "session.list");
    assert_eq!(
        input,
        json!({"query":{
            "directory":app.location.directory,"parentID":null,"background":"exclude","limit":50
        }})
    );
    let Reply::List(generation, result) = timeout(Duration::from_secs(3), jobs.join_next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    else {
        panic!("expected a Home list result")
    };
    assert_eq!(generation, state.location_gen);
    state.listing = false;
    app.settle_sessions(result);
    for (tick, size) in (4..).zip([WIDE, SMALL, WIDE]) {
        let text = draw(&app, size).rows().join("\n");
        read_due_sessions(&mut state, &mut jobs, &client, &mut app, now + PACE * tick);
        assert!(jobs.is_empty(), "a settled redraw requested another page");
        assert_eq!(text.matches("Pine crossing").count(), 1);
        assert!(!text.contains("Loading recent Sessions"));
        assert!(text.contains("keep my draft"));
        assert!(app.editing_draft() && app.id.is_none() && matches!(app.modal, Modal::None));
    }
    assert_eq!(view::frame(&app, WIDE).cursor, Some(caret));
    assert_eq!(app.draft.text(), "keep my draft");
    assert!(!app.has_unsent_submissions());
    client.shutdown().await.unwrap();
}

#[test]
fn narrow_home_editing_and_resize_share_the_same_center_and_caret() {
    let mut app = home();
    let grid = draw(&app, WIDE);
    let title = grid
        .rows()
        .iter()
        .position(|row| row.contains("Start a conversation"))
        .expect("Home heading");
    assert_eq!(title, 23);
    at(&grid, 74, title, "Start a conversation");
    at(&grid, 29, title + 5, "▌  ❯  Message YCoding…");
    at(&grid, 32, title + 7, "+ Attach   ◉ Voice   ⋯ Tools");
    local(&mut app, Key::Char('i'), WIDE);
    assert_eq!(
        view::frame(&app, WIDE).cursor,
        Some((35, (title + 5) as u16))
    );
    type_text(&mut app, "hello", WIDE);
    for size in [SMALL, (79, 23), (49, 18), (42, 12), (24, 8), WIDE] {
        draw(&app, size);
        let frame = view::frame(&app, size);
        let (x, y) = frame
            .cursor
            .expect("visible editable caret below the reference minimum");
        assert!(usize::from(x) < size.0 && usize::from(y) < size.1);
        assert!(
            frame.lines[usize::from(y)].text.contains("hello"),
            "{size:?}"
        );
    }
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.draft.text(), "hello");
}

#[test]
fn finder_text_is_inert_and_cannot_reach_the_terminal_writer_as_controls() {
    let mut app = home();
    local(&mut app, Key::Function(2, false), SMALL);
    local(
        &mut app,
        Key::Paste("\u{1b}]8;;bad\u{7}\u{202e}test".into()),
        SMALL,
    );
    local(&mut app, Key::Enter, SMALL);
    let grid = draw(&app, SMALL);
    at(&grid, 6, 9, "No match. Try a shorter name.");
    for row in grid.rows() {
        assert!(!row.contains(['\u{1b}', '\u{7}', '\u{202e}']));
    }
    assert!(app.id.is_none());
    assert!(app.draft.text().is_empty());
}

#[test]
fn tab_and_reverse_tab_select_one_composer_action_and_never_send_the_draft() {
    let mut app = opening();
    local(&mut app, Key::Char('i'), SMALL);
    type_text(&mut app, "draft", SMALL);
    local(&mut app, Key::Escape, SMALL);
    let mut visited = Vec::new();
    for _ in 0..16 {
        local(&mut app, Key::Tab, SMALL);
        let grid = draw(&app, SMALL);
        let markers = (0..grid.height)
            .flat_map(|row| {
                grid.row(row)
                    .iter()
                    .enumerate()
                    .filter_map(move |(col, cell)| (cell.symbol() == "▸").then_some((col, row)))
            })
            .collect::<Vec<_>>();
        assert_eq!(markers.len(), 1);
        if markers[0] == (4, 18) {
            break;
        }
        visited.push(markers[0]);
    }
    at(&draw(&app, SMALL), 4, 18, "▸+ Attach");
    local(&mut app, Key::Tab, SMALL);
    at(&draw(&app, SMALL), 15, 18, "▸◉ Voice");
    local(&mut app, Key::BackTab, SMALL);
    at(&draw(&app, SMALL), 4, 18, "▸+ Attach");
    local(&mut app, Key::Escape, SMALL);
    assert!(!draw(&app, SMALL).rows().join("\n").contains('▸'));
    assert!(!visited.is_empty());
    assert_eq!(app.draft.text(), "draft");
}

#[test]
fn theme_switching_changes_role_colors_without_moving_the_controls() {
    let mut app = opening();
    let mut landing = home();
    for (mode, name, canvas, index, y, action) in [
        ("dark", "ycoding", 0x0d0e13, 0x121319, 0x67d7a4, 0x73e3bd),
        ("light", "ycoding", 0xf3f3f9, 0xfcfbff, 0x077c60, 0x06614a),
        (
            "dark",
            "high-contrast",
            0x000000,
            0x08080b,
            0x70ffb0,
            0x86ffd5,
        ),
        ("dark", "monochrome", 0x111111, 0x191919, 0xffffff, 0xffffff),
    ] {
        let rgb = |code: u32| iocraft::Color::Rgb {
            r: (code >> 16) as u8,
            g: (code >> 8) as u8,
            b: code as u8,
        };
        app.apply_settings(Settings::with(
            json!({"theme":{"mode":mode,"name":name},"animations":false}),
        ));
        landing.apply_settings(Settings::with(
            json!({"theme":{"mode":mode,"name":name},"animations":false}),
        ));
        let brand = draw(&landing, WIDE);
        at(&brand, 4, 1, "▚▞  YCoding");
        assert_eq!(brand.row(1)[4].fg, rgb(y));
        assert_eq!(brand.row(1)[8].fg, rgb(action));
        let grid = draw(&app, WIDE);
        at(&grid, 2, 0, "▄   ▄");
        at(&grid, 25, 1, "+ New");
        assert_eq!(grid.row(0)[2].fg, rgb(y), "{name} {mode}");
        assert_eq!(grid.row(1)[25].fg, rgb(action), "{name} {mode}");
        assert_eq!(grid.row(0)[32].bg, rgb(index), "{name} {mode}");
        assert_eq!(grid.row(0)[33].bg, rgb(canvas), "{name} {mode}");
        tap(&mut app, 149, 1, WIDE);
        at(&draw(&app, WIDE), 41, 14, "▌ Focus");
        local(&mut app, Key::Escape, WIDE);
    }
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"system"},"terminal":{"braille":false}}),
    ));
    local(&mut app, Key::ThemeMode(true), WIDE);
    let light = draw(&app, WIDE);
    assert_eq!(
        light.row(0)[33].bg,
        iocraft::Color::Rgb {
            r: 243,
            g: 243,
            b: 249
        }
    );
    assert!(
        !light
            .rows()
            .iter()
            .any(|text| text.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)))
    );
    local(&mut app, Key::ThemeMode(false), WIDE);
    let dark = draw(&app, WIDE);
    assert_eq!(
        dark.row(0)[33].bg,
        iocraft::Color::Rgb {
            r: 13,
            g: 14,
            b: 19
        }
    );
    assert_eq!(dark.rows(), light.rows());
}

#[test]
fn effective_leader_hints_never_offer_exit_as_the_queue() {
    let mut app = opening();
    app.online = true;
    app.fresh = true;
    local(&mut app, Key::Ctrl('x'), WIDE);
    let header = draw(&app, WIDE).rows().remove(1);
    assert!(
        header.contains("Q Pending") && header.contains("q Exit"),
        "{header}"
    );
    assert!(!header.contains("q Pending"));
    assert!(matches!(app.edit(Key::Char('q'), WIDE), Action::Quit));
    app.apply_settings(Settings::with(json!({"keybinds":{
        "session_queued_prompts":"<leader>k", "app_exit":"ctrl+d", "session_list":"none"
    }})));
    local(&mut app, Key::Ctrl('x'), WIDE);
    let header = draw(&app, WIDE).rows().remove(1);
    assert!(header.contains("k Pending"), "{header}");
    assert!(
        !header.contains("q Exit")
            && !header.contains("l Sessions")
            && !header.contains("Q Pending")
    );
    local(&mut app, Key::Char('k'), WIDE);
    assert!(matches!(app.modal, Modal::Pending(0)));
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Ctrl('x'), WIDE);
    local(&mut app, Key::Char('q'), WIDE);
    assert!(matches!(app.modal, Modal::None));
    let mut landing = home();
    local(&mut landing, Key::Ctrl('x'), WIDE);
    let header = draw(&landing, WIDE).rows().remove(1);
    assert!(
        !header.contains("Pending") && header.contains("q Exit"),
        "{header}"
    );
}

#[test]
fn the_leader_and_a_picker_filter_take_precedence_over_printable_shortcuts() {
    let mut app = home();
    local(&mut app, Key::Ctrl('x'), WIDE);
    assert!(matches!(app.edit(Key::Char('l'), WIDE), Action::List));
    let grid = draw(&app, WIDE);
    assert!(grid.rows()[1].contains("Session library"));
    let filter = "find i?:/";
    type_text(&mut app, filter, WIDE);
    let grid = draw(&app, WIDE);
    assert!(grid.rows().iter().any(|line| line.contains(filter)));
    assert!(!grid.rows().iter().any(|line| line.contains("ALL SCREENS")));
    assert!(app.draft.text().is_empty());
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 4, 1, "▚▞  YCoding");
}

#[test]
fn a_disabled_mouse_cannot_open_a_control_or_move_the_editor() {
    let mut app = opening();
    app.apply_settings(Settings::with(json!({"mouse":false})));
    draw(&app, WIDE);
    for (col, row) in [(150, 1), (6, 18), (44, 40), (123, 42)] {
        tap(&mut app, col, row, WIDE);
        at(&draw(&app, WIDE), 1, 14, "▌");
        assert!(view::frame(&app, WIDE).cursor.is_none());
    }
    local(&mut app, Key::Function(2, false), WIDE);
    tap(&mut app, 44, 15, WIDE);
    at(&draw(&app, WIDE), 41, 14, "▌ Focus");
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "keep", WIDE);
    tap(&mut app, 43, 40, WIDE);
    assert_eq!(view::frame(&app, WIDE).cursor, Some((47, 40)));
    assert_eq!(app.draft.text(), "keep");
}

#[test]
fn command_search_never_settles_or_preselects_a_live_or_replaced_request() {
    let kind = decision::Kind::Permission;
    for settings in [false, true] {
        for label in ["Allow once", "Allow for this Session", "Deny"] {
            for replacement in [
                None,
                Some("new"),
                Some("revised"),
                Some("other owner"),
                Some("gone"),
            ] {
                let mut app = opening();
                app.online = true;
                app.fresh = true;
                let owner = app.id.clone().unwrap();
                let request =
                    |id: &str, session: &str, revision: u64| {
                        decision::Pending::parse(kind, &owner, &json!({
                        "id":id,"rootSessionID":owner,"sessionID":session,"revision":revision,
                        "action":"read","resources":["notes/scope.txt"],"save":["notes/*"]
                    })).unwrap()
                    };
                if settings {
                    local(&mut app, Key::Function(2, false), WIDE);
                    type_text(&mut app, "setshortcuts", WIDE);
                    local(&mut app, Key::Enter, WIDE);
                    assert!(
                        draw(&app, WIDE)
                            .rows()
                            .join("\n")
                            .contains("Search commands")
                    );
                } else {
                    local(&mut app, Key::Char('i'), WIDE);
                    type_text(&mut app, "/commands", WIDE);
                }
                local(&mut app, Key::Enter, WIDE);
                assert!(draw(&app, WIDE).rows().join("\n").contains("Commands"));
                app.establish_decisions(kind, vec![request("per_first", &owner, 1)]);
                type_text(&mut app, label, WIDE);
                assert!(
                    draw(&app, WIDE).rows().join("\n").contains(label),
                    "{label}"
                );
                if let Some(change) = replacement {
                    let requests = match change {
                        "new" => vec![request("per_second", &owner, 1)],
                        "revised" => vec![request("per_first", &owner, 2)],
                        "other owner" => vec![request("per_first", "ses_other", 1)],
                        _ => Vec::new(),
                    };
                    app.establish_decisions(kind, requests);
                }
                local(&mut app, Key::Enter, WIDE);
                if replacement.is_none() {
                    let review = draw(&app, WIDE).rows().join("\n");
                    assert!(review.contains("notes/scope.txt"), "{review}");
                }
                local(&mut app, Key::Repeat(Box::new(Key::Enter)), WIDE);
                if matches!(app.modal, Modal::Decision) {
                    local(&mut app, Key::Enter, WIDE);
                }
                assert_eq!(app.id.as_deref(), Some(owner.as_str()));
                assert!(app.draft.text().is_empty());
            }
        }
    }
}

#[test]
fn screen_and_command_search_have_distinct_keys_and_do_not_type_or_send() {
    let mut app = opening();
    local(&mut app, Key::Paste("saved draft".into()), WIDE);
    for key in [Key::Function(2, false), Key::Ctrl('p')] {
        local(&mut app, key, WIDE);
        at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
        local(&mut app, Key::Escape, WIDE);
    }
    local(&mut app, Key::Ctrl('x'), WIDE);
    local(&mut app, Key::Char('/'), WIDE);
    let shown = draw(&app, WIDE).rows().join("\n");
    assert!(
        shown.contains("Commands") && !shown.contains("ALL SCREENS"),
        "{shown}"
    );
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.draft.text(), "saved draft");
    app.apply_settings(Settings::with(
        json!({"keybinds":{"command_list":"f12","command_search":"f11"}}),
    ));
    local(&mut app, Key::Function(11, false), WIDE);
    assert!(draw(&app, WIDE).rows().join("\n").contains("Commands"));
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Function(12, false), WIDE);
    at(&draw(&app, WIDE), 43, 9, "ALL SCREENS");
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.draft.text(), "saved draft");
}

fn work() -> App {
    let mut app = opening();
    app.online = true;
    app.fresh = true;
    app.transcript.zone = Some(0);
    app.transcript.info = json!({"id":app.id,"title":"Compile grammar","location":{"directory":app.location.directory}});
    app.transcript.messages = vec![
        json!({"id":"p1","type":"user","text":"Check the grammar","time":{"created":60_000}}),
        json!({"id":"a1","type":"assistant","agent":"build","time":{"created":60_100},"content":[
            {"id":"late","type":"tool","name":"shell","state":{"status":"running","input":{"command":"cargo test"}},"time":{"ran":62_000}},
            {"id":"early","type":"tool","name":"read","state":{"status":"completed","input":{"path":"first.rs"},"content":[{"type":"text","text":"first source"}]},"time":{"ran":61_000,"completed":61_900}},
            {"id":"broken","type":"tool","name":"shell","state":{"status":"completed","input":{"command":"check grammar"},"structured":{"exit":7}},"time":{"ran":63_000,"completed":64_000}}
        ]}),
    ];
    app.transcript.running = true;
    app
}

#[test]
fn board_lanes_use_outcomes_and_open_the_owning_attempt() {
    let mut app = work();
    local(&mut app, Key::Function(4, false), WIDE);
    let grid = draw(&app, WIDE);
    for (x, heading, content) in [
        (37, "● Complete", "first.rs"),
        (80, "● Running", "cargo test"),
        (123, "● Review", "check grammar"),
    ] {
        at(&grid, x, 8, heading);
        assert!(
            cells(&grid, x, 13, 41).contains(content),
            "{}",
            grid.rows().join("\n")
        );
    }
    tap(&mut app, 40, 13, WIDE);
    let details = draw(&app, WIDE).rows().join("\n");
    assert!(
        details.contains("first.rs") && details.contains("first source"),
        "{details}"
    );
    app.transcript.messages[1]["content"].as_array_mut().unwrap().push(json!({"type":"tool","id":"next","name":"shell","state":{"status":"running","input":{"command":"newer command"}}}));
    let details = draw(&app, WIDE).rows().join("\n");
    assert!(
        details.contains("first source") && !details.contains("newer command"),
        "{details}"
    );
    local(&mut app, Key::Escape, WIDE);
    let compact = draw(&app, SMALL).rows().join("\n");
    assert!(
        compact.contains("first.rs")
            && compact.contains("check grammar")
            && !compact.contains("● Running"),
        "{compact}"
    );
    app.transcript.messages[1]["content"][0]["state"]["status"] = Value::Null;
    let grid = draw(&app, WIDE);
    assert!((10..39).any(|row| cells(&grid, 123, row, 41).contains("cargo test")));
}

fn approval_cell(app: &App, size: (usize, usize), label: &str) -> (usize, usize) {
    let rows = draw(app, size).rows();
    rows.iter()
        .enumerate()
        .find_map(|(row, line)| {
            let (prefix, _) = line.split_once(label)?;
            Some((row, terminal::cell_width(prefix)))
        })
        .unwrap_or_else(|| panic!("{label} missing at {size:?}: {rows:#?}"))
}

fn approval_request(
    kind: decision::Kind,
    owner: &str,
    name: &str,
    revision: u64,
) -> decision::Pending {
    decision::Pending::parse(
        kind,
        owner,
        &json!({
            "id":"req_same","sessionID":owner,"action":"read","resources":[name],"revision":revision
        }),
    )
    .unwrap()
}

#[test]
fn approval_press_cannot_vote_on_changed_board_content_under_the_same_label() {
    for size in [SMALL, WIDE] {
        for (kind, operation) in [
            (decision::Kind::Permission, "session.permission.reply"),
            (decision::Kind::Guardrail, "session.guardrail.request.reply"),
        ] {
            for (resource, revision) in [("notes/south.txt", 1), ("notes/north.txt", 2)] {
                let mut app = work();
                app.sheets.view = crate::sheet::View::Board;
                app.sheets.classic = true;
                let owner = app.id.clone().unwrap();
                let first = approval_request(kind, &owner, "notes/north.txt", 1);
                let next = approval_request(kind, &owner, resource, revision);
                assert_eq!(first.identity, next.identity);
                app.establish_decisions(kind, vec![first]);
                let (row, col) = approval_cell(&app, size, "[y] Allow once");
                local(&mut app, Key::MouseDown { row, col }, size);
                app.establish_decisions(kind, vec![next.clone()]);
                assert_eq!(approval_cell(&app, size, "[y] Allow once"), (row, col));
                assert!(
                    matches!(app.edit(Key::Click { row, col }, size), Action::None),
                    "{kind:?} {size:?}: the release voted on a replacement"
                );
                assert!(app.decision_draft.is_none());
                assert_eq!(app.live_decisions().count(), 1);
                local(&mut app, Key::MouseDown { row, col }, size);
                app.establish_decisions(kind, vec![next.clone()]);
                let Action::Control(identity, call, _) = app.edit(Key::Click { row, col }, size)
                else {
                    panic!("an unchanged request lost its fresh click")
                };
                assert_eq!(identity, Identity::Decision(next.identity));
                assert_eq!(call.operation, operation);
                assert_eq!(call.scope, Scope::Session(owner));
                assert_eq!(call.request["params"]["requestID"], "req_same");
                assert_eq!(call.request["payload"]["reply"], "once");
            }
        }
    }
}

#[test]
fn approval_press_cannot_select_a_replacement_dock_button() {
    for size in [SMALL, WIDE] {
        let mut app = work();
        let owner = app.id.clone().unwrap();
        let kind = decision::Kind::Permission;
        app.establish_decisions(
            kind,
            vec![approval_request(kind, &owner, "notes/north.txt", 1)],
        );
        app.dock_live_decision();
        let (row, col) = approval_cell(&app, size, "[y] Allow once");
        local(&mut app, Key::MouseDown { row, col }, size);
        app.establish_decisions(
            kind,
            vec![approval_request(kind, &owner, "notes/south.txt", 1)],
        );
        assert_eq!(approval_cell(&app, size, "[y] Allow once"), (row, col));
        local(&mut app, Key::Click { row, col }, size);
        assert_eq!(
            app.decision_draft.as_ref().unwrap().selected,
            None,
            "the new dock inherited the old press"
        );
        local(&mut app, Key::Enter, size);
        tap(&mut app, col, row, size);
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
            panic!("reselecting the current dock button must work")
        };
        assert_eq!(call.operation, "session.permission.reply");
        assert_eq!(call.request["payload"]["reply"], "once");
    }
}

#[test]
fn approval_press_cannot_open_a_replaced_command_search_result() {
    let mut app = work();
    let kind = decision::Kind::Permission;
    let owner = app.id.clone().unwrap();
    app.open_command_search();
    app.establish_decisions(
        kind,
        vec![approval_request(kind, &owner, "notes/north.txt", 1)],
    );
    type_text(&mut app, "allow once", WIDE);
    let (row, col) = approval_cell(&app, WIDE, "Allow once");
    local(&mut app, Key::MouseDown { row, col }, WIDE);
    app.establish_decisions(
        kind,
        vec![approval_request(kind, &owner, "notes/south.txt", 1)],
    );
    assert_eq!(approval_cell(&app, WIDE, "Allow once"), (row, col));
    local(&mut app, Key::Click { row, col }, WIDE);
    assert!(
        matches!(app.modal, Modal::Commands(_)),
        "a press on the old result opened the replacement"
    );
    assert!(app.decision_draft.is_none());
    tap(&mut app, col, row, WIDE);
    assert!(matches!(app.modal, Modal::Decision));
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, None);
    assert!(
        draw(&app, WIDE)
            .rows()
            .join("\n")
            .contains("notes/south.txt")
    );
    local(&mut app, Key::Enter, WIDE);
}

#[test]
fn gate_choices_are_unselected_and_clickable_only_on_the_visible_label() {
    let mut app = work();
    let kind = decision::Kind::Permission;
    let owner = app.id.clone().unwrap();
    let request = decision::Pending::parse(
        kind,
        &owner,
        &json!({
            "id":"per_wait", "sessionID":owner, "action":"read", "resources":["notes/grammar.txt"]
        }),
    )
    .unwrap();
    let id = request.identity.clone();
    app.establish_decisions(kind, vec![request]);
    app.sheets.view = crate::sheet::View::Board;
    app.sheets.classic = true;
    for size in [SMALL, (160, 48)] {
        let grid = draw(&app, size);
        let rows = grid.rows();
        let hits = view::hotspots(&app, size);
        for (label, action) in [("[n] Deny", "Deny"), ("[y] Allow once", "Allow once")] {
            let (row, prefix) = rows
                .iter()
                .enumerate()
                .find_map(|(row, line)| line.split_once(label).map(|(prefix, _)| (row, prefix)))
                .unwrap_or_else(|| panic!("{size:?}: {label}: {rows:#?}"));
            let x = terminal::cell_width(prefix);
            let spot = hits
                .iter()
                .find(|spot| spot.row == row && spot.cols.contains(&x))
                .unwrap();
            assert_eq!(spot.cols, x..x + label.len());
            assert_eq!(
                spot.intent,
                crate::atelier::Intent::Gate(id.clone(), action.into())
            );
            assert!(!grid.row(row)[x].bold);
            for col in [x - 1, x + label.len()] {
                assert!(crate::atelier::at(&hits, row, col).is_none());
            }
        }
        assert!(!rows.iter().any(|row| row.contains("[a]")));
    }
    assert_eq!(app.live_decisions().count(), 1);
    assert!(app.decision_draft.is_none());
}

#[test]
fn a_long_board_heading_keeps_its_case_and_click_target_across_layouts() {
    let mut app = work();
    let prompt =
        "Check every pending operation across both projects and report the final state for 東京";
    app.transcript.messages[0]["text"] = json!(prompt);
    local(&mut app, Key::Function(4, false), WIDE);
    for size in [SMALL, (100, 30), (140, 42)] {
        let frame = view::frame(&app, size);
        let mut heading = Vec::new();
        for hit in view::hotspots(&app, size) {
            if hit.intent == crate::atelier::Intent::Unit("p1".into()) {
                let line = terminal::cells(&frame.lines[hit.row], size.0);
                heading.push(
                    line[hit.cols]
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .collect::<String>(),
                );
            }
        }
        assert_eq!(heading.len(), 2, "{size:?}: {heading:?}");
        assert_eq!(heading.join(" "), prompt);
        assert!(app.draft.text().is_empty());
    }
}

#[test]
fn timeline_keeps_the_selected_attempt_when_an_earlier_event_arrives() {
    let mut app = work();
    app.draft.insert("kept 🪁");
    local(&mut app, Key::Function(5, false), WIDE);
    let grid = draw(&app, WIDE);
    let line = |text: &str| {
        grid.rows()
            .iter()
            .position(|row| row.contains(text))
            .unwrap()
    };
    assert!(line("first.rs") < line("cargo test") && line("cargo test") < line("check grammar"));
    local(&mut app, Key::Home, WIDE);
    local(&mut app, Key::Down, WIDE);
    app.transcript.messages[1]["content"].as_array_mut().unwrap().push(json!({"id":"before","type":"tool","name":"read","time":{"ran":60_500,"completed":60_555},"state":{"status":"completed","input":{"path":"before.rs"}}}));
    local(&mut app, Key::Enter, SMALL);
    let details = draw(&app, WIDE).rows().join("\n");
    assert!(
        details.contains("first source") && !details.contains("before.rs"),
        "{details}"
    );
    local(&mut app, Key::Escape, WIDE);
    at(&draw(&app, WIDE), 37, 1, "│◂  Workspace / Timeline");
    assert_eq!(app.draft.text(), "kept 🪁");
    local(&mut app, Key::Escape, WIDE);
    assert!(matches!(app.sheets.view, crate::sheet::View::Focus));
}

#[test]
fn timeline_never_offers_or_settles_gate_shortcuts() {
    let mut app = work();
    local(&mut app, Key::Function(5, false), WIDE);
    let owner = app.id.clone().unwrap();
    let kind = decision::Kind::Permission;
    let request=decision::Pending::parse(kind,&owner,&json!({"id":"per_wait","sessionID":owner,"action":"read","resources":["notes/grammar.txt"],"save":["notes/*"]})).unwrap();
    app.establish_decisions(kind, vec![request]);
    for size in [SMALL, WIDE] {
        let text = draw(&app, size).rows().join("\n");
        for key in ['y', 'a', 'n'] {
            assert!(!text.contains(&format!("[{key}]")), "{text}");
            local(&mut app, Key::Char(key), size);
            assert!(matches!(app.modal, Modal::None));
        }
    }
    assert_eq!(app.live_decisions().count(), 1);
    assert!(app.draft.text().is_empty());
}

#[test]
fn chat_heads_left_align_and_hidden_reasoning_stays_private() {
    let mut app = work();
    app.transcript.running = false;
    app.transcript.messages[1]["time"]["completed"] = json!(69_000);
    app.transcript.messages[1]["content"] = json!([
        {"type":"reasoning","hidden":true,"text":"**private heading**\n\nprivate body"},
        {"type":"text","text":"Grammar checked"}
    ]);
    let grid = draw(&app, WIDE);
    let text = grid.rows().join("\n");
    assert!(!text.contains("private"), "{text}");
    let row = |value: &str| {
        grid.rows()
            .iter()
            .position(|line| line.contains(value))
            .unwrap()
    };
    at(&grid, 37, row("▏♙ You"), "▏♙ You");
    at(&grid, 40, row("Check the grammar"), "Check the grammar");
    at(&grid, 37, row("✦  YCoding"), "✦  YCoding");
    at(&grid, 40, row("Grammar checked"), "Grammar checked");
    assert!(row("Check the grammar") < row("Grammar checked"));
}

#[test]
fn approved_shell_moves_details_but_keeps_the_composer_and_permissions_reachable() {
    let mut app = work();
    app.autonomy = json!({"effective":{"permissions":"auto","guardrails":"auto","answers":"auto","execution":"full_access"}});
    app.transcript.info["model"] =
        json!({"providerID":"test","id":"solver","variant":"high","profile":"west"});
    app.diagnostics =
        Some(json!({"context":{"percent":55.0},"cache":{"readReported":true,"hitRatio":0.42}}));
    app.usage = Some(json!({"scope":"session","cost":31.56}));
    for size in [SMALL, (110, 50), (150, 45), WIDE, (209, 51)] {
        let grid = draw(&app, size);
        let rows = grid.rows();
        let start = if size.0 >= 119 {
            (size.0 / 5).clamp(25, 39)
        } else {
            0
        };
        assert!(cells(&grid, start, 0, size.0 - start).trim().is_empty());
        assert!(rows[1].contains("Compile grammar") && rows[1].contains("F2"));
        let status = &rows[size.1 - 3];
        for label in ["Approval: Auto", "Full Access", "55%", "F1 Keys"] {
            assert!(status.contains(label), "{size:?}: {status}");
        }
        for noise in [
            "gfx:",
            "Goal ",
            "defer off",
            "commands",
            "cache 42%",
            "$31.56",
            "Solver",
            "working",
            "ready",
        ] {
            assert!(!status.contains(noise), "{size:?}: {status}");
        }
        assert!(
            cells(&grid, start, size.1 - 2, size.0 - start)
                .trim()
                .is_empty()
        );
        let tools = &rows[size.1 - 6];
        for label in [
            "Attach", "Voice", "Tools", "Meetings", "Solver", "high", "west",
        ] {
            assert!(tools.contains(label), "{size:?}: {tools}");
        }
        assert_eq!(rows.iter().filter(|s| s.contains("● Working")).count(), 1);
        assert!(!rows[size.1 - 11].contains('$'));
        let at = terminal::cell_width(status.split_once("F1 Keys").unwrap().0);
        tap(&mut app, at, size.1 - 3, size);
        assert_eq!(app.visible_destination(), Some("help"));
        assert!(
            draw(&app, size)
                .rows()
                .join("\n")
                .contains("Keyboard guide")
        );
        local(&mut app, Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
    }
}

#[test]
fn approved_team_routes_and_edit_focus_never_interrupt_or_apply_a_stale_press() {
    let mut app = work();
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "blmthun?", WIDE);
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.draft.text(), "blmthun?");
    assert!(!app.editing_draft());
    assert!(app.live_interrupt());
    for way in 0..3 {
        match way {
            0 => local(&mut app, Key::Char('t'), WIDE),
            1 => {
                let spot = view::hotspots(&app, WIDE)
                    .into_iter()
                    .find(|s| {
                        s.intent == crate::atelier::Intent::Destination("team") && s.cols.start == 1
                    })
                    .unwrap();
                tap(&mut app, spot.cols.start + 5, spot.row, WIDE);
            }
            _ => {
                local(&mut app, Key::Function(2, false), WIDE);
                type_text(&mut app, "team", WIDE);
                local(&mut app, Key::Enter, WIDE);
            }
        }
        assert!(app.inspecting());
        assert!(draw(&app, WIDE).rows().join("\n").contains("Finished"));
        assert!(!app.live_interrupt());
        assert!(view::hotspots(&app, WIDE).is_empty());
        local(&mut app, Key::Escape, WIDE);
        assert!(!app.inspecting());
        assert_eq!(app.draft.text(), "blmthun?");
        assert!(app.live_interrupt());
    }
    local(&mut app, Key::Function(4, false), WIDE);
    assert!(!app.live_interrupt());
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.sheets.view, crate::sheet::View::Focus);
    assert!(matches!(
        app.edit(Key::Escape, WIDE),
        Action::Control(Identity::Interrupt(_), _, _)
    ));
}

#[test]
fn approved_landscape_preferences_reopen_and_compact_width_does_not_write_them() {
    let file = std::env::temp_dir().join(format!("{}-cli.json", random_hex().unwrap()));
    std::fs::write(
        &file,
        r#"{"animations":false,"landscape":{"home":false},"terminal":{"graphics":"text"}}"#,
    )
    .unwrap();
    let mut app = work();
    app.apply_settings(Settings::read(Some(file.clone())));
    for key in ['l', 'm', 'b'] {
        local(&mut app, Key::Char(key), WIDE);
    }
    let before = std::fs::read(&file).unwrap();
    let mut reopened = work();
    reopened.apply_settings(Settings::read(Some(file.clone())));
    assert_eq!(
        reopened.settings.snapshot()["landscape"],
        json!({"index":false,"motion":false,"home":false,"sidebar":false})
    );
    assert_eq!(reopened.settings.graphics_mode(), "text");
    draw(&reopened, SMALL);
    at(&draw(&reopened, WIDE), 2, 1, "▚▞");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    local(&mut reopened, Key::Char('l'), WIDE);
    assert_eq!(
        Settings::read(Some(file.clone())).snapshot()["landscape"],
        json!({"index":true,"motion":false,"home":false,"sidebar":true})
    );
    std::fs::remove_file(file).unwrap();
}

#[test]
fn skills_back_restores_the_same_read_and_shortcut_recording_owns_function_keys() {
    let mut app = crate::browse::sample();
    app.online = true;
    app.fresh = true;
    let id = app.id.clone();
    app.draft.insert("draft stays here");
    app.sheets.parked = true;
    let draft = app.draft.text();
    assert!(matches!(
        app.show_destination("sessionSkills"),
        Action::Skills(_)
    ));
    local(&mut app, Key::Function(2, false), WIDE);
    assert!(app.finder_open());
    assert!(draw(&app, WIDE).rows().join("\n").contains("157 / 157"));
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Function(3, false), WIDE);
    assert_eq!(app.workbench_id(), "focus");
    assert!(!crate::skills::dialog_open(&app));
    crate::skills::settle(&mut app, vec![], vec![]);
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.workbench_id(), "sessionSkills");
    assert!(
        !draw(&app, WIDE)
            .rows()
            .join("\n")
            .contains("Loading session skills")
    );
    local(&mut app, Key::Escape, WIDE);
    assert!(matches!(app.show_destination("binding"), Action::None));
    local(&mut app, Key::Function(2, false), WIDE);
    assert!(app.finder_open());
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Enter, WIDE);
    local(&mut app, Key::Function(3, false), WIDE);
    assert_eq!(app.workbench_id(), "binding");
    assert_eq!(app.id, id);
    assert_eq!(app.draft.text(), draft);
}

#[test]
fn side_chats_returns_to_the_same_draft_and_restores_its_page_on_back() {
    let mut app = opening();
    let id = app.id.clone();
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "Keep this draft", WIDE);
    local(&mut app, Key::Escape, WIDE);
    assert!(!app.editing_draft());
    assert!(matches!(app.show_destination("side"), Action::None));
    assert_eq!(app.workbench_id(), "side");
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::SideChats)
    );
    draw(&app, SMALL);
    draw(&app, WIDE);
    local(&mut app, Key::Function(3, false), WIDE);
    assert_eq!(app.workbench_id(), "focus");
    assert_eq!(crate::composer::visible(&app), None);
    at(&draw(&app, WIDE), 1, 14, "▌");
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.workbench_id(), "side");
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::SideChats)
    );
    local(&mut app, Key::Function(4, false), SMALL);
    assert_eq!(app.workbench_id(), "board");
    assert_eq!(crate::composer::visible(&app), None);
    assert_eq!(app.id, id);
    assert_eq!(app.draft.text(), "Keep this draft");
}
