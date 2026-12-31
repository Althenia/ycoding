use super::{Action, App, Key, Location, Selection, apply_event, next_visual, terminal, view};
use crate::{
    settings::Settings,
    testing::{self, Grid},
};
use iocraft::Color;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

type Size = (usize, usize);
const WIDE: Size = (168, 48);
const SMALL: Size = (80, 24);
const SESSION: &str = "ses_conversation";
const EPOCH: &str = "epoch_conversation";
const MINUTE: u64 = (9 * 60 + 49) * 60_000;
const PROMPTS: [(&str, &str); 6] = [
    ("msg_z", "First **start**"),
    ("msg_b", "Second `value`"),
    ("msg_y", "Third สวัสดี"),
    ("msg_c", "Fourth 界🪁"),
    ("msg_x", "Fifth cafe\u{301}"),
    ("msg_d", "Sixth  finish"),
];

fn start(selection: Selection, animations: bool) -> App {
    let mut app = App::new(
        Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        selection,
    );
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"animations":animations}),
    ));
    app.online = true;
    app.fresh = true;
    app.epoch = EPOCH.into();
    app.transcript.zone = Some(0);
    app.presentation_time = Some(0);
    local(&mut app, Key::Focus(true), WIDE);
    app
}

fn page(rows: &[Value]) -> Value {
    json!({
        "sourceEpoch":EPOCH,
        "session":{"id":SESSION,"location":{"directory":"/synthetic"},"title":"Notes"},
        "watermark":{"aggregateID":SESSION,"seq":20},
        "messages":rows
    })
}

fn prompts() -> Vec<Value> {
    PROMPTS
        .iter()
        .enumerate()
        .map(|(i, (id, text))| {
            json!({
                "id":id,"type":"user","text":text,"metadata":{"inputOrigin":"direct"},
                "time":{"created":MINUTE + i as u64 * 1_000,"consumed":MINUTE + 10_000}
            })
        })
        .collect()
}

fn chat(rows: &[Value]) -> App {
    let mut app = start(Selection::Exact(SESSION.into()), false);
    app.establish_snapshot(page(rows), EPOCH, SESSION).unwrap();
    app
}

fn draw(app: &App, size: Size) -> Grid {
    let frame = view::frame(app, size);
    let grid = testing::grid(&frame);
    assert_eq!((grid.width, grid.height), size);
    grid
}

#[track_caller]
fn local(app: &mut App, key: Key, size: Size) {
    assert!(
        matches!(app.edit(key.clone(), size), Action::None),
        "{key:?} dispatched an effect"
    );
}

#[track_caller]
fn locate(grid: &Grid, needle: &str) -> (usize, usize) {
    grid.rows()
        .iter()
        .enumerate()
        .find_map(|(row, text)| {
            let offset = text.find(needle)?;
            Some((row, terminal::cell_width(&text[..offset])))
        })
        .unwrap_or_else(|| panic!("missing {needle:?} at {}×{}", grid.width, grid.height))
}

fn click(app: &mut App, (row, col): (usize, usize), size: Size) -> Action {
    local(app, Key::MouseDown { row, col }, size);
    app.edit(Key::Click { row, col }, size)
}

#[track_caller]
fn copied(action: Action, expected: &str) {
    let text = match action {
        Action::Copy(text) => text,
        Action::Clip(clip) => clip.text,
        _ => panic!("selection did not dispatch a clipboard write"),
    };
    assert_eq!(text, expected);
}

#[test]
fn six_message_menus_still_copy_individual_canonical_sources() {
    let rows = prompts();
    let mut app = chat(&rows);
    for (id, source) in PROMPTS {
        let (row, col) = locate(&draw(&app, WIDE), source.split_once(' ').unwrap().0);
        let point = view::transcript_point(&app, WIDE, (row, col), false).unwrap();
        assert_eq!(point.id, id);
        local(&mut app, Key::MenuClick { row, col }, WIDE);
        assert_eq!(app.message_menu.as_ref().unwrap().id, id);
        copied(app.edit(Key::Enter, WIDE), source);
        assert!(app.message_menu.is_none());
    }
    assert_eq!(app.transcript.messages, rows);
}

#[test]
fn composer_owns_navigation_letters_arrows_and_multiline_paste() {
    let mut app = chat(&prompts());
    let preferences = app.settings.snapshot();
    local(&mut app, Key::Char('i'), WIDE);
    for c in "blmnchtuBLMNCHTU".chars() {
        local(&mut app, Key::Char(c), WIDE);
    }
    local(&mut app, Key::Paste("\nภาษาไทย 界🪁".into()), SMALL);
    let end = app.draft.cursor();
    local(&mut app, Key::Up, SMALL);
    assert!(app.draft.cursor() < end);
    local(&mut app, Key::Down, SMALL);
    assert_eq!(app.draft.cursor(), end);
    let cursor = view::frame(&app, SMALL).cursor.expect("editor caret");
    local(&mut app, Key::Function(2, false), SMALL);
    assert!(app.finder_open());
    local(&mut app, Key::Escape, SMALL);
    assert_eq!(view::frame(&app, SMALL).cursor, Some(cursor));
    assert_eq!(app.draft.text(), "blmnchtuBLMNCHTU\nภาษาไทย 界🪁");
    assert_eq!(app.settings.snapshot(), preferences);
    assert!(!app.has_unsent_submissions());
}

#[test]
fn six_independent_admissions_share_one_byline_and_consumed_receipt() {
    let mut app = chat(&[]);
    let mut seq = 20;
    let mut receive = |app: &mut App, kind: &str, created: u64, mut data: Value| {
        seq += 1;
        data["sessionID"] = json!(SESSION);
        let event = json!({"sourceEpoch":EPOCH,"created":created,"type":kind,
            "durable":{"aggregateID":SESSION,"seq":seq},"data":data});
        let mut sync = false;
        assert!(apply_event(app, &event, &mut sync));
        assert!(!sync, "{kind} requested a second page");
    };
    for (i, (id, text)) in PROMPTS.iter().enumerate() {
        receive(
            &mut app,
            "session.input.admitted",
            MINUTE + i as u64,
            json!({
                "inputID":id,"input":{"type":"user","delivery":"steer",
                "data":{"text":text,"metadata":{"inputOrigin":"direct"}}}
            }),
        );
    }
    assert_eq!(app.transcript.pending.len(), 6);
    for (i, (id, _)) in PROMPTS.iter().enumerate() {
        receive(
            &mut app,
            "session.input.promoted",
            MINUTE + 100 + i as u64 * 1_000,
            json!({"inputID":id}),
        );
    }
    let ids = PROMPTS.map(|(id, _)| id);
    receive(
        &mut app,
        "session.input.consumed",
        MINUTE + 10_000,
        json!({"inputIDs":ids}),
    );
    assert!(app.transcript.pending.is_empty());
    assert_eq!(
        view::visible_messages(&app, WIDE)
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ids
    );
    let screen = draw(&app, WIDE).rows().join("\n");
    assert_eq!(
        screen.matches("You").count(),
        1,
        "one visual group, six IDs"
    );
    assert_eq!(screen.matches("09:49").count(), 1);
    assert_eq!(screen.matches('✓').count(), 2);
    for ((id, text), message) in PROMPTS.iter().zip(&app.transcript.messages) {
        assert_eq!(message["id"], *id);
        assert_eq!(message["text"], *text);
        assert_eq!(message["time"]["consumed"], MINUTE + 10_000);
        assert_eq!(message["metadata"]["inputOrigin"], "direct");
    }
}

#[test]
fn same_minute_snapshot_aligns_one_compact_group_with_the_reply() {
    let mut rows = prompts();
    rows.push(json!({"type":"assistant","id":"msg_reply","time":{"created":MINUTE+60_000,"completed":MINUTE+61_000},
        "content":[{"type":"text","text":"Received all items"}]}));
    let app = chat(&rows);
    let grid = draw(&app, WIDE);
    let screen = grid.rows();
    let (header, origin) = locate(&grid, "You");
    assert_eq!(screen.iter().filter(|line| line.contains("You")).count(), 1);
    assert!(screen[header].contains("09:49") && screen[header].contains("✓✓"));
    assert!(locate(&grid, "09:49").1.abs_diff(origin) < 12);
    assert_eq!(
        grid.row(header)[origin].fg,
        Color::Rgb {
            r: 161,
            g: 204,
            b: 246
        }
    );
    let mut previous = header;
    for (id, text) in PROMPTS {
        let pos = locate(&grid, text.split_once(' ').unwrap().0);
        assert_eq!(pos.1, origin, "{id} left edge");
        assert!((1..=2).contains(&(pos.0 - previous)), "{id} not compact");
        assert_eq!(
            view::transcript_point(&app, WIDE, pos, false).unwrap().id,
            id
        );
        let first = &grid.row(pos.0)[origin];
        assert_eq!(
            first.bg,
            Color::Rgb {
                r: 21,
                g: 26,
                b: 36
            }
        );
        assert_eq!(
            first.fg,
            Color::Rgb {
                r: 242,
                g: 245,
                b: 252
            }
        );
        previous = pos.0;
    }
    let (reply, col) = locate(&grid, "Received all items");
    assert!(reply > previous);
    assert_eq!(col, origin);
    assert_eq!(app.transcript.messages, rows);
}

#[test]
fn keyboard_selects_and_copies_six_sources_in_order_and_clamps_at_each_end() {
    let rows = prompts();
    let mut app = chat(&rows);
    for (index, (_, source)) in PROMPTS.iter().enumerate() {
        local(&mut app, Key::Down, WIDE);
        let grid = draw(&app, WIDE);
        let (row, col) = locate(&grid, source.split_once(' ').unwrap().0);
        assert!(
            grid.rows()[row].contains("Copy"),
            "missing Copy at item {}",
            index + 1
        );
        assert!(grid.rows()[row].contains("09:49") && grid.rows()[row].contains("✓✓"));
        assert_eq!(
            grid.row(row)[col].bg,
            Color::Rgb {
                r: 36,
                g: 55,
                b: 75
            }
        );
        locate(&grid, &format!("{} / 6", index + 1));
        copied(app.edit(Key::Ctrl('c'), WIDE), source);
        assert!(app.quit_confirmation.is_none());
    }
    local(&mut app, Key::Down, WIDE);
    copied(app.edit(Key::CtrlCPress, WIDE), PROMPTS[5].1);
    local(&mut app, Key::Escape, WIDE);
    assert!(!draw(&app, WIDE).rows().join("\n").contains("Copy"));
    local(&mut app, Key::Up, WIDE);
    copied(app.edit(Key::Ctrl('c'), WIDE), PROMPTS[5].1);
    for _ in 0..6 {
        local(&mut app, Key::Up, WIDE);
    }
    copied(app.edit(Key::Ctrl('c'), WIDE), PROMPTS[0].1);
    #[cfg(target_os = "macos")]
    copied(
        app.edit(terminal::decode_input(b"\x1b[99;9u").pop().unwrap(), WIDE),
        PROMPTS[0].1,
    );
    assert_eq!(app.transcript.messages, rows);
}

#[test]
fn each_clicked_prompt_exposes_only_its_own_copy_target() {
    let mut app = chat(&prompts());
    for (_, source) in PROMPTS {
        let target = locate(&draw(&app, WIDE), source.split_once(' ').unwrap().0);
        assert!(matches!(click(&mut app, target, WIDE), Action::None));
        let selected = draw(&app, WIDE);
        assert_eq!(selected.rows().join("\n").matches("Copy").count(), 1);
        let copy = locate(&selected, "Copy");
        assert_eq!(copy.0, target.0);
        copied(click(&mut app, copy, WIDE), source);
        assert!(matches!(click(&mut app, target, WIDE), Action::None));
        assert!(!draw(&app, WIDE).rows().join("\n").contains("Copy"));
    }
}

#[test]
fn reflow_and_prepend_keep_the_selected_id_and_reject_an_old_copy_press() {
    let mut rows = prompts();
    let source = "Fourth **ข้อความ**\n  next line 界🪁";
    rows[3]["text"] = json!(source);
    let mut app = chat(&[]);
    let mut head = page(&rows[2..]);
    head["before"] = json!("earlier");
    app.establish_snapshot(head, EPOCH, SESSION).unwrap();
    let pos = locate(&draw(&app, WIDE), "next line");
    assert!(matches!(click(&mut app, pos, WIDE), Action::None));
    let grid = draw(&app, WIDE);
    locate(&grid, "2 / 4");
    let (row, col) = locate(&grid, "Copy");
    local(&mut app, Key::MouseDown { row, col }, WIDE);
    assert_eq!(app.transcript.before.as_deref(), Some("earlier"));
    assert!(
        app.transcript
            .older(SESSION, EPOCH, "earlier", page(&rows[..2]))
            .unwrap()
    );
    local(&mut app, Key::Click { row, col }, SMALL);
    locate(&draw(&app, SMALL), "4 / 6");
    copied(app.edit(Key::Ctrl('c'), SMALL), source);
    assert_eq!(app.transcript.messages, rows);
}

#[test]
fn minute_day_and_unconfirmed_delivery_split_otherwise_adjacent_prompts() {
    for change in [60_000, 86_400_000] {
        let mut rows = prompts();
        for item in &mut rows[3..] {
            item["time"]["created"] = json!(MINUTE + change);
            item["time"]["consumed"] = json!(MINUTE + change + 1);
        }
        let grid = draw(&chat(&rows), WIDE);
        assert_eq!(
            grid.rows().join("\n").matches("You").count(),
            2,
            "{change} ms"
        );
    }
    let mut rows = prompts();
    rows[2]["time"].as_object_mut().unwrap().remove("consumed");
    let app = chat(&rows);
    let grid = draw(&app, WIDE);
    let lines = grid.rows();
    let headers = lines
        .iter()
        .filter(|line| line.contains("You"))
        .collect::<Vec<_>>();
    assert_eq!(headers.len(), 3);
    assert!(headers[0].contains("✓✓") && headers[2].contains("✓✓"));
    assert_eq!(headers[1].matches('✓').count(), 1);
    assert_eq!(app.transcript.messages, rows);
}

#[test]
fn an_unknown_origin_or_an_intervening_reply_cannot_join_two_direct_runs() {
    for intervening in [
        json!({"id":"msg_unknown","type":"user","text":"Unknown sender","time":{"created":MINUTE+2_500,"consumed":MINUTE+10_000}}),
        json!({"id":"msg_agent","type":"user","text":"Delegated input","metadata":{"inputOrigin":"coordination"},"time":{"created":MINUTE+2_500,"consumed":MINUTE+10_000}}),
        json!({"id":"msg_reply","type":"assistant","time":{"created":MINUTE+2_500,"completed":MINUTE+2_700},"content":[{"type":"text","text":"Intervening reply"}]}),
    ] {
        let mut rows = prompts();
        rows.insert(3, intervening);
        let mut app = chat(&rows);
        for first in ["First", "Fourth"] {
            let at = locate(&draw(&app, WIDE), first);
            assert!(matches!(click(&mut app, at, WIDE), Action::None));
            locate(&draw(&app, WIDE), "1 / 3");
            local(&mut app, Key::Escape, WIDE);
        }
    }
}

fn art(grid: &Grid) -> Vec<(usize, usize, char, Color)> {
    let mut pixels = Vec::new();
    for y in 0..grid.height {
        for (x, cell) in grid.row(y).iter().enumerate() {
            if let Some(c @ '\u{2801}'..='\u{28ff}') = cell.symbol().chars().next() {
                pixels.push((x, y, c, cell.fg));
            }
        }
    }
    pixels
}

fn scene(app: &mut App, ms: u64) -> Grid {
    app.presentation_time = Some(ms);
    draw(app, WIDE)
}

fn fast_tick(app: &App) -> bool {
    let now = Instant::now();
    next_visual(app, WIDE, now).is_some_and(|at| at > now && at <= now + Duration::from_millis(110))
}

#[test]
fn visible_landing_landscape_loops_in_twelve_seconds_without_moving_the_editor() {
    let mut app = start(Selection::Home, true);
    local(&mut app, Key::Char('i'), WIDE);
    local(&mut app, Key::Paste("เก็บ draft 🪁".into()), WIDE);
    let cursor = view::frame(&app, WIDE).cursor.expect("visible caret");
    let prefs = app.settings.snapshot();
    let initial = art(&scene(&mut app, 0));
    assert!(!initial.is_empty());
    let mut previous = initial.clone();
    for ms in [3_000, 6_000, 9_000, 12_000] {
        let current = art(&scene(&mut app, ms));
        assert!(
            !current.is_empty() && current != previous,
            "stationary art at {ms} ms"
        );
        assert_eq!(current == initial, ms == 12_000, "phase at {ms} ms");
        assert_eq!(view::frame(&app, WIDE).cursor, Some(cursor));
        assert_eq!(app.draft.text(), "เก็บ draft 🪁");
        previous = current;
    }
    assert_eq!(app.settings.snapshot(), prefs);
    assert!(!app.has_unsent_submissions());
}

#[test]
fn landscape_tick_stops_behind_finder_on_blur_pause_fold_and_disconnect() {
    let mut app = start(Selection::Home, true);
    draw(&app, WIDE);
    assert!(fast_tick(&app), "visible landscape has no 10 fps deadline");
    local(&mut app, Key::Function(2, false), WIDE);
    assert!(!fast_tick(&app));
    local(&mut app, Key::Escape, WIDE);
    assert!(fast_tick(&app));
    local(&mut app, Key::Focus(false), WIDE);
    assert!(!fast_tick(&app));
    local(&mut app, Key::Focus(true), WIDE);
    assert!(fast_tick(&app));
    let phase = art(&scene(&mut app, 1_200));
    local(&mut app, Key::Char('m'), WIDE);
    assert!(!fast_tick(&app));
    assert!(art(&scene(&mut app, 4_200)) == phase);
    local(&mut app, Key::Char('m'), WIDE);
    assert!(art(&draw(&app, WIDE)) == phase, "resume jumped ahead");
    assert!(fast_tick(&app));
    local(&mut app, Key::Char('l'), WIDE);
    scene(&mut app, 4_400);
    assert!(!fast_tick(&app));
    local(&mut app, Key::Char('l'), WIDE);
    scene(&mut app, 4_600);
    assert!(fast_tick(&app));
    app.disconnected("Connection lost");
    assert!(!fast_tick(&app));
}

#[test]
fn wide_fold_eases_for_200ms_and_reverses_from_the_current_row() {
    let mut app = start(Selection::Home, true);
    let title = |app: &mut App, ms| locate(&scene(app, ms), "Start a conversation").0;
    let expanded = title(&mut app, 0);
    local(&mut app, Key::Char('l'), WIDE);
    assert_eq!(title(&mut app, 0), expanded);
    let quarter = title(&mut app, 50);
    let half = title(&mut app, 100);
    let folded = title(&mut app, 200);
    assert!(
        expanded > quarter && quarter > half && half > folded,
        "{expanded} → {quarter} → {half} → {folded}"
    );
    let distance = (expanded - folded) as f64;
    assert!(((expanded - quarter) as f64 - distance * 0.146_446_61).abs() <= 1.0);
    assert!(((expanded - half) as f64 - distance * 0.5).abs() <= 1.0);
    locate(&draw(&app, WIDE), "Show landscape");
    local(&mut app, Key::Char('l'), WIDE);
    let turning = title(&mut app, 300);
    assert!(turning.abs_diff(half) <= 1);
    local(&mut app, Key::Char('l'), WIDE);
    assert_eq!(title(&mut app, 300), turning);
    assert_eq!(title(&mut app, 500), folded);
    assert!(app.draft.text().is_empty());
}

#[test]
fn reduced_motion_is_still_and_no_braille_keeps_the_editor() {
    let mut app = start(Selection::Home, false);
    let first = art(&scene(&mut app, 0));
    assert!(!first.is_empty());
    assert!(art(&scene(&mut app, 3_000)) == first);
    assert!(!fast_tick(&app));
    app.settings
        .update(&["terminal", "braille"], json!(false))
        .unwrap();
    local(&mut app, Key::Char('i'), SMALL);
    local(&mut app, Key::Paste("Text only".into()), SMALL);
    for size in [SMALL, WIDE] {
        let grid = draw(&app, size);
        assert!(art(&grid).is_empty());
        locate(&grid, "Text only");
        assert!(view::frame(&app, size).cursor.is_some());
    }
    assert!(!fast_tick(&app));
}

#[test]
fn reduced_motion_folds_independently_and_rail_restore_keeps_parked_draft() {
    let mut landing = start(Selection::Home, false);
    local(&mut landing, Key::Char('l'), WIDE);
    let folded = draw(&landing, WIDE);
    locate(&folded, "Show landscape");
    assert!(art(&folded).is_empty());
    let mut app = chat(&prompts());
    app.apply_settings(Settings::with(landing.settings.snapshot()));
    assert!(!art(&draw(&app, WIDE)).is_empty());
    local(&mut app, Key::Char('i'), WIDE);
    local(&mut app, Key::Paste("Unsent 🪁".into()), WIDE);
    local(&mut app, Key::Escape, WIDE);
    let cursor = app.draft.cursor();
    local(&mut app, Key::Char('l'), WIDE);
    let sidebar = draw(&app, WIDE);
    locate(&sidebar, "Show landscape");
    assert!(art(&sidebar).is_empty());
    local(&mut app, Key::Char('b'), WIDE);
    let rail = draw(&app, WIDE);
    assert!(!rail.rows().join("\n").contains("Show landscape"));
    assert!(art(&rail).is_empty());
    let saved = app.settings.snapshot();
    draw(&app, SMALL);
    draw(&app, WIDE);
    assert_eq!(app.settings.snapshot(), saved);
    local(&mut app, Key::Char('b'), WIDE);
    let restored = draw(&app, WIDE);
    assert_eq!(
        locate(&restored, "Show landscape"),
        locate(&sidebar, "Show landscape")
    );
    local(&mut app, Key::Char('b'), WIDE);
    local(&mut app, Key::Char('l'), WIDE);
    assert!(!art(&draw(&app, WIDE)).is_empty());
    assert_eq!(app.draft.text(), "Unsent 🪁");
    assert_eq!(app.draft.cursor(), cursor);
    assert!(!app.editing_draft());
    assert!(!app.has_unsent_submissions());
    landing.apply_settings(Settings::with(app.settings.snapshot()));
    locate(&draw(&landing, WIDE), "Show landscape");
}
