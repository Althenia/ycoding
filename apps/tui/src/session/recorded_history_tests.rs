use super::{Action, App, Key, Location, Selection, view};
use crate::testing;
use serde_json::{Value, json};

const SIZE: (usize, usize) = (168, 48);
fn start(content: Vec<Value>) -> App {
    let mut app = App::new(
        Location {
            directory: "/isolated".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_parent".into()),
    );
    app.transcript.messages =
        vec![json!({"type":"assistant","id":"msg_calls","content":content,"finish":"tool-calls"})];
    app
}
fn read(app: &App) -> String {
    testing::grid(&view::frame(app, SIZE)).rows().join("\n")
}
fn local(app: &mut App, key: Key) {
    assert!(
        matches!(app.edit(key, SIZE), Action::None),
        "reading recorded history must not start work"
    );
}
fn call(index: usize, term: &str) -> Value {
    let mut input = json!({"action":"history","search":term});
    if index > 15 {
        input["before"] = json!("long-internal-cursor-should-never-be-in-the-transcript");
    }
    json!({"type":"tool","name":"session_control","id":format!("part_{index}"),"state":{"status":"completed","input":input,"output":"raw-result-never-in-overview"},"time":{"created":1000+index*1000,"ran":1000+index*1000,"completed":2000+index*1000}})
}

mod reader_grid {
    use super::{Action, App, Key, SIZE, json, start, testing, view};
    use crate::{chrome, settings::Settings, terminal, theme, ui};

    type Size = (usize, usize);
    const SMALL: Size = (80, 24);

    #[track_caller]
    fn press(app: &mut App, size: Size, key: Key) {
        assert!(
            matches!(app.edit(key, size), Action::None),
            "reader dispatched work"
        );
        assert!(!app.has_unsent_submissions());
    }

    fn tap(app: &mut App, size: Size, (row, col): Size) {
        press(app, size, Key::MouseDown { row, col });
        press(app, size, Key::Click { row, col });
    }

    fn read_only(app: &mut App, exercise: impl FnOnce(&mut App)) {
        let transcript = &app.transcript;
        let messages = transcript.messages.clone();
        let anchor = transcript.anchor.clone();
        let pending = transcript.pending.clone();
        let settings = app.settings.snapshot();
        let draft = app.draft.visible_cursor();
        let editing = app.editing_draft();
        exercise(app);
        assert!(!app.inspecting());
        assert!(app.transcript.messages == messages && app.transcript.pending == pending);
        assert!(app.transcript.anchor == anchor && app.settings.snapshot() == settings);
        assert!(app.draft.visible_cursor() == draft && app.editing_draft() == editing);
    }

    #[derive(PartialEq)]
    struct Panel {
        x: usize,
        y: usize,
        cells: Vec<Vec<testing::GridCell>>,
    }

    impl Panel {
        fn text(&self) -> String {
            self.cells
                .iter()
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn unwrapped(&self) -> String {
            self.cells
                .iter()
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .map(|line| line.trim().to_owned())
                .collect::<String>()
        }

        fn selected(&self, app: &App) -> Option<Size> {
            let color = ui::color(theme::resolve(app, chrome::SELECTED));
            self.cells.iter().enumerate().find_map(|(y, row)| {
                let x = row
                    .iter()
                    .position(|c| c.bg == color && !c.symbol().trim().is_empty())?;
                Some((self.y + y, self.x + x))
            })
        }

        fn other_groups(&self) -> Size {
            let (y, x) = self
                .cells
                .iter()
                .enumerate()
                .find_map(|(y, row)| {
                    let x = row.windows("Other groups".len()).position(|cells| {
                        cells.iter().map(|c| c.symbol()).collect::<String>() == "Other groups"
                    })?;
                    Some((y, x))
                })
                .expect("missing group disclosure");
            (self.y + y, self.x + x)
        }
    }

    #[track_caller]
    fn panel(app: &App, size: Size) -> Panel {
        assert!(app.inspecting());
        let frame = view::frame(app, size);
        let grid = testing::grid(&frame);
        assert_eq!((grid.width, grid.height), size);
        assert!(frame.cursor.is_none() && app.page_spots.borrow().is_empty());
        let mut bounds = Vec::new();
        for (y, line) in frame.lines.iter().enumerate() {
            assert!(line.hit.is_none() && line.links.is_empty());
            let mut cols = Vec::new();
            terminal::visit_cells(line, size.0, |x, ink, _| {
                if ink.backdrops == 0 {
                    assert_eq!(ink.tint, 0);
                    assert_ne!(grid.row(y)[x].bg, iocraft::Color::Reset);
                    cols.push(x);
                }
            });
            if let Some(&x) = cols.first() {
                assert!(cols.into_iter().eq(x..size.0 - x));
                bounds.push((x, y));
            }
        }
        let &(x, y) = bounds.first().expect("no panel");
        assert!(
            bounds
                .iter()
                .enumerate()
                .all(|(i, &cell)| cell == (x, y + i))
        );
        assert!(y.abs_diff(size.1 - y - bounds.len()) <= 1);
        let cells = bounds
            .iter()
            .map(|&(_, row)| grid.row(row)[x..size.0 - x].to_vec())
            .collect();
        Panel { x, y, cells }
    }

    fn input_only(term: &str) -> App {
        let mut app = start(vec![
            json!({"type":"tool","name":"session_control","id":"part_input",
            "state":{"input":{"action":"history","search":term}}}),
        ]);
        app.transcript.still = true;
        app
    }

    #[test]
    fn single_row_fits_the_content_and_preserves_focus_on_back_and_resize() {
        let mut app = input_only("one");
        app.draft.insert("parked");
        app.sheets.parked = true;
        read_only(&mut app, |app| {
            for size in [SMALL, SIZE] {
                press(app, size, Key::Char('h'));
                let root = panel(app, size);
                assert!(root.cells.len() <= 11, "one row must not fill the viewport");
                let (row, col) = root.selected(app).expect("no focused term");
                press(app, size, Key::MouseDown { row, col });
                let resized = (size.0 - 1, size.1 - 1);
                panel(app, resized);
                press(app, resized, Key::Click { row, col });
                assert!(panel(app, size) == root, "resize reused a stale press");
                tap(app, size, (row, col));
                let calls = panel(app, size);
                assert!(calls != root);
                press(app, size, Key::Enter);
                assert!(panel(app, size) != calls);
                press(app, size, Key::Escape);
                assert!(panel(app, size) == calls);
                press(app, size, Key::Escape);
                assert!(panel(app, size) == root);
                press(app, size, Key::Escape);
                assert!(!app.inspecting());
            }
        });
    }

    #[test]
    fn wrapped_term_keeps_whole_graphemes_and_a_single_pointer_target() {
        let term = "界e\u{301}".repeat(34);
        let mut app = input_only(&term);
        read_only(&mut app, |app| {
            press(app, SIZE, Key::Char('h'));
            let wide = panel(app, SIZE);
            let size = (44, 22);
            let wrapped = panel(app, size);
            assert!(wrapped.cells.len() > wide.cells.len());
            let mut letters = String::new();
            let mut last = None;
            for (y, row) in wrapped.cells.iter().enumerate() {
                for (x, cell) in row.iter().enumerate() {
                    if matches!(cell.symbol(), "界" | "e\u{301}") {
                        letters.push_str(cell.symbol());
                        last = Some((wrapped.y + y, wrapped.x + x));
                    }
                }
            }
            assert!(letters == term, "term truncated or grapheme split");
            tap(app, size, last.expect("missing wrapped row"));
            assert!(panel(app, size) != wrapped);
            press(app, size, Key::Escape);
            assert!(panel(app, SIZE) == wide);
            press(app, SIZE, Key::Escape);
        });
    }

    #[test]
    fn evicted_selection_is_not_an_empty_reader_or_a_different_record() {
        let mut app = input_only("only");
        press(&mut app, SMALL, Key::Char('h'));
        press(&mut app, SMALL, Key::Enter);
        let open = panel(&app, SMALL);
        assert!(open.selected(&app).is_some());
        app.transcript.messages.clear();
        let evicted = panel(&app, SMALL);
        assert!(evicted.selected(&app).is_none() && evicted != open);
        press(&mut app, SMALL, Key::Enter);
        assert!(panel(&app, SMALL) == evicted);
        for _ in 0..2 {
            if app.inspecting() {
                press(&mut app, SMALL, Key::Escape);
            }
        }
        assert!(!app.inspecting());
        read_only(&mut app, |app| {
            press(app, SMALL, Key::Char('h'));
            let empty = panel(app, SMALL);
            assert!(empty.selected(app).is_none() && empty.text() != evicted.text());
            press(app, SMALL, Key::Enter);
            assert!(panel(app, SMALL) == empty);
            press(app, SMALL, Key::Escape);
        });
    }

    fn recorded() -> App {
        let mut app = super::recorded_session("YCODING_TEST_HISTORY_SNAPSHOT");
        app.transcript.still = true;
        app
    }

    fn history_rows(app: &App, size: Size) -> Vec<(Size, String, String, String)> {
        let frame = view::frame(app, size);
        let grid = testing::grid(&frame);
        frame
            .lines
            .iter()
            .enumerate()
            .filter_map(|(row, line)| {
                let terminal::Hit::Toggle {
                    message,
                    part,
                    target,
                } = line.hit.as_ref()?
                else {
                    return None;
                };
                let nested = target.strip_prefix("history:")?;
                let col = view::track(app, size)
                    .find(|&x| grid.row(row)[x].symbol().starts_with(char::is_alphabetic))?;
                Some(((row, col), message.clone(), part.clone(), nested.to_owned()))
            })
            .collect()
    }

    #[test]
    #[ignore = "requires YCODING_TEST_HISTORY_SNAPSHOT from the four-group local trace"]
    fn recorded_group_disclosure_switches_by_pointer_and_keyboard_without_effects() {
        let mut app = recorded();
        let size = (168, 100);
        let rows = history_rows(&app, size);
        assert_eq!(rows.len(), 4);
        let (point, message, part, _) = rows
            .iter()
            .find(|(_, message, part, nested)| {
                nested.is_empty()
                    && app
                        .transcript
                        .find(message)
                        .and_then(|m| m["content"].as_array())
                        .is_some_and(|parts| {
                            parts.iter().any(|p| {
                                p["id"].as_str() == Some(part.as_str())
                                    && p["state"]["structured"]["stop"] == "budget"
                            })
                        })
            })
            .expect("requires the isolated stopped call");
        read_only(&mut app, |app| {
            tap(app, size, *point);
            let root = panel(app, SMALL);
            let text = root.text();
            assert!(!text.contains(message) && !text.contains(part));
            let heading = root.other_groups();
            tap(app, SMALL, heading);
            let toggled = panel(app, SMALL);
            assert_ne!(toggled.cells.len(), root.cells.len());
            if toggled.cells.len() < root.cells.len() {
                tap(app, SMALL, toggled.other_groups());
            }
            press(app, SMALL, Key::Home);
            press(app, SMALL, Key::Down);
            press(app, SMALL, Key::Down);
            let expanded = panel(app, SMALL);
            let group = expanded.selected(app).expect("other group not focused");
            press(app, SMALL, Key::Enter);
            let switched = panel(app, SMALL);
            assert!(switched != root && switched != expanded);
            press(app, SIZE, Key::Home);
            press(app, SIZE, Key::Enter);
            assert!(!panel(app, SIZE).text().contains(part));
            press(app, SIZE, Key::Escape);
            press(app, SIZE, Key::Escape);
            assert!(!app.inspecting());
            tap(app, size, *point);
            let reopened = panel(app, SMALL);
            if reopened.cells.len() < expanded.cells.len() {
                tap(app, SMALL, reopened.other_groups());
            }
            tap(app, SMALL, group);
            assert!(panel(app, SMALL) == switched);
            press(app, SMALL, Key::Escape);
        });
    }

    #[test]
    #[ignore = "requires YCODING_TEST_HISTORY_SNAPSHOT with two dedicated three-call programs"]
    fn grouping_none_keeps_each_nested_identity_and_scroll_position() {
        let mut app = recorded();
        app.apply_settings(Settings::with(json!({"session":{"grouping":"none"}})));
        let size = (168, 100);
        let rows = history_rows(&app, size);
        assert_eq!(rows.len(), 11);
        let nested = rows
            .iter()
            .filter(|(_, _, _, n)| !n.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(nested.len(), 6);
        read_only(&mut app, |app| {
            for (point, message, part, index) in nested {
                let source = app.transcript.find(message).unwrap()["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"].as_str() == Some(part.as_str()))
                    .unwrap();
                let record =
                    &source["state"]["structured"]["toolCalls"][index.parse::<usize>().unwrap()];
                let child = record["id"]
                    .as_str()
                    .expect("missing invocation identity")
                    .to_owned();
                tap(app, size, *point);
                let root = panel(app, SIZE);
                assert!(!root.text().contains(&child) && !root.unwrapped().contains(&child));
                press(app, SIZE, Key::Enter);
                press(app, SIZE, Key::Enter);
                let detail = panel(app, SIZE);
                let text = detail.text();
                assert!(
                    text.contains(message)
                        && text.contains(part)
                        && detail.unwrapped().contains(&child)
                );
                for _ in 0..3 {
                    press(app, SIZE, Key::Escape);
                }
                assert!(!app.inspecting());
            }
            let short = (80, 12);
            press(app, SMALL, Key::Char('h'));
            let root = panel(app, SMALL);
            tap(app, SMALL, root.other_groups());
            if panel(app, SMALL).cells.len() < root.cells.len() {
                tap(app, SMALL, root.other_groups());
            }
            press(app, short, Key::Home);
            let first = panel(app, short);
            press(app, short, Key::PageDown);
            assert!(panel(app, short) != first);
            press(app, short, Key::End);
            let end = panel(app, short);
            assert!(end != first && end.selected(app).is_some());
            panel(app, SIZE);
            assert!(panel(app, short) == end);
            let (row, col) = end.selected(app).unwrap();
            press(app, short, Key::Wheel { up: true, row, col });
            assert!(panel(app, short) != end);
            press(app, short, Key::End);
            assert!(panel(app, short) == end);
            press(app, short, Key::Home);
            assert!(panel(app, short) == first);
            press(app, short, Key::Escape);
        });
    }
}

#[test]
fn eighteen_recorded_searches_expand_to_fifteen_terms_without_an_effect() {
    let terms = [
        "modify",
        "podman",
        "virtual",
        "Linux",
        "linux",
        "guest",
        "gpt-",
        "subagent",
        "Astra",
        "Helium",
        "only use",
        "packag",
        "release from local only",
        "bro we release",
        "deployment",
        "credential",
        "gpt-",
        "Astra",
    ];
    let mut app = start(terms.iter().enumerate().map(|(i, t)| call(i, t)).collect());
    let before = app.transcript.messages.clone();
    let frame = read(&app);
    assert_eq!(frame.matches("Searched session history").count(), 1);
    assert!(frame.contains("18 calls") && frame.contains("18s"));
    assert!(!frame.contains("long-internal-cursor") && !frame.contains("raw-result-never"));
    local(&mut app, Key::Char('h'));
    let open = read(&app);
    assert!(open.contains("Session history") && open.contains("15 search terms"));
    for _ in 0..3 {
        local(&mut app, Key::Down);
    }
    local(&mut app, Key::Enter);
    let detail = read(&app);
    assert!(detail.contains("Linux") && detail.contains("linux"));
    assert!(detail.contains("part_3") && detail.contains("part_4"));
    local(&mut app, Key::Escape);
    local(&mut app, Key::Escape);
    assert_eq!(app.transcript.messages, before);
    assert_eq!(read(&app), frame);
}
#[test]
fn nested_searches_keep_error_and_reply_boundaries() {
    let nested = json!({"type":"tool","id":"part_exec","name":"execute","state":{"status":"completed","structured":{"toolCalls":[{"tool":"session_control","input":{"action":"history","search":"ภาษาไทย"},"status":"completed"},{"tool":"session_control","input":{"action":"history","search":"ภาษาไทย"},"status":"completed"}]}}});
    let mut failed = call(0, "denied");
    failed["state"]["status"] = json!("error");
    failed["state"]["error"] = json!({"message":"Access denied"});
    let app = start(vec![
        nested,
        failed,
        json!({"type":"text","text":"One answer"}),
        call(3, "again"),
    ]);
    let text = read(&app);
    assert_eq!(text.matches("Searched session history").count(), 2);
    assert!(
        text.contains("2 calls")
            && text.contains("1 call")
            && text.contains("One answer")
            && text.contains("Access denied")
    );
}

fn recorded_session(source: &str) -> App {
    let bytes =
        std::fs::read(std::env::var_os(source).expect("private snapshot required")).unwrap();
    let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
    let session = &snapshot["session"];
    let id = session["id"].as_str().unwrap().to_owned();
    let epoch = snapshot["sourceEpoch"].as_str().unwrap().to_owned();
    let mut app = App::new(
        Location {
            directory: session["location"]["directory"].as_str().unwrap().into(),
            workspace_id: None,
        },
        Selection::Exact(id.clone()),
    );
    app.epoch.clone_from(&epoch);
    app.transcript.latest(&id, &epoch, snapshot).unwrap();
    app
}

#[test]
#[ignore = "requires YCODING_TEST_HISTORY_SNAPSHOT with an isolated stopped search after earlier calls"]
fn a_stopped_call_does_not_report_a_search_or_a_miss() {
    let mut app = recorded_session("YCODING_TEST_HISTORY_SNAPSHOT");
    let (target, reason) = app
        .transcript
        .messages
        .iter()
        .find_map(|message| {
            let part = message["content"].as_array()?.iter().find(|part| {
                part["name"] == "session_control"
                    && part["state"]["input"]["search"].is_string()
                    && part["state"]["structured"]["stop"] == "budget"
            })?;
            Some((
                (
                    message["id"].as_str()?.to_owned(),
                    part["id"].as_str()?.to_owned(),
                    None,
                ),
                part["state"]["structured"]["reason"].as_str()?.to_owned(),
            ))
        })
        .expect("a recorded direct budget stop with its reason");
    let grid = testing::grid(&view::frame(&app, SIZE));
    let rows = grid.rows();
    assert!(!rows.iter().any(|row| row.contains("1 budget stops")));
    let y = rows
        .iter()
        .position(|row| row.contains("History search · 1 call") && row.contains("Limit reached"))
        .expect("one attempted lookup, not a completed search");
    let x = crate::terminal::cell_width(rows[y].split_once("Limit reached").unwrap().0);
    assert_eq!(grid.row(y)[x].fg, testing::rgb(crate::chrome::WARNING));
    assert!(matches!(app.inspect_history(Some(target)), Action::None));
    let root = read(&app);
    assert!(root.contains("Selected group · 1 call · 1 search term"));
    assert_eq!(root.matches("Other groups · 3").count(), 1);
    assert!(!root.contains("Other burst") && !root.contains("Esc Back"));
    local(&mut app, Key::Enter);
    local(&mut app, Key::Enter);
    let detail = read(&app);
    assert!(detail.contains("History lookup limit reached"));
    assert!(detail.contains("No new scan ran for this call."));
    assert!(detail.contains(&reason));
    assert!(!detail.contains("Esc Close") && detail.contains("Esc Back"));
}

#[test]
#[ignore = "requires YCODING_TEST_HISTORY_SNAPSHOT with direct and nested repeats in the latest group"]
fn a_later_reuse_and_limit_are_not_hidden_by_the_first_outcome() {
    let mut app = recorded_session("YCODING_TEST_HISTORY_SNAPSHOT");
    local(&mut app, Key::Char('h'));
    let root = read(&app);
    assert!(
        root.lines()
            .any(|row| row.contains("Found") && row.contains("Reused hit")),
        "term must show the hit and its reuse"
    );
    assert!(
        root.lines().any(|row| row.contains("Limit reached")
            && (row.contains("Found") || row.contains("No match"))),
        "term must include the later stop"
    );
    assert!(root.contains("Selected group · 5 calls"));
    assert!(!root.contains("msg_") && !root.contains("part_") && !root.contains("call_"));
    local(&mut app, Key::Escape);
    assert!(
        read(&app)
            .lines()
            .any(|row| row.contains("5 calls") && row.contains("1 limited"))
    );
}

#[test]
#[ignore = "requires YCODING_TEST_HISTORY_PAGED with an unfinished page and a genuine older hit"]
fn an_older_hit_does_not_replace_the_unfinished_page_or_look_like_a_miss() {
    let mut app = recorded_session("YCODING_TEST_HISTORY_PAGED");
    local(&mut app, Key::Char('h'));
    let root = read(&app);
    assert!(
        root.lines()
            .any(|row| row.contains("Unfinished") && row.contains("Found")),
        "both outcomes must be visible for one term"
    );
    assert!(root.contains("2 calls · 1 search term"));
    assert!(!root.contains("No match") && !root.contains("msg_"));
    local(&mut app, Key::Enter);
    let attempts = read(&app);
    assert!(attempts.find("Unfinished").unwrap() < attempts.rfind("Found").unwrap());
    assert!(attempts.contains("older"));
}

#[test]
fn singular_plural_missing_reason_and_narrow_width_summary_and_detail() {
    let stopped_no_reason = json!({
        "type": "tool",
        "name": "session_control",
        "id": "part_stop_0",
        "state": {
            "status": "completed",
            "input": {"action": "history", "search": "deploy"},
            "structured": {"stop": "budget", "found": false}
        }
    });
    let mut app = start(vec![stopped_no_reason.clone()]);
    let grid = testing::grid(&view::frame(&app, SIZE));
    let rows = grid.rows();
    assert!(!rows.iter().any(|row| row.contains("1 budget stops")));
    let y = rows
        .iter()
        .position(|row| row.contains("History search · 1 call") && row.contains("Limit reached"))
        .expect("single stopped search summary");
    let x = crate::terminal::cell_width(rows[y].split_once("Limit reached").unwrap().0);
    assert_eq!(grid.row(y)[x].fg, testing::rgb(crate::chrome::WARNING));

    local(&mut app, Key::Char('h'));
    let root = read(&app);
    assert!(root.contains("Selected group · 1 call · 1 search term"));
    assert!(root.contains("Esc Close") && !root.contains("Esc Back"));
    assert!(!root.contains("part_stop_0") && !root.contains("msg_calls"));
    local(&mut app, Key::Enter);
    local(&mut app, Key::Enter);
    let detail = read(&app);
    assert!(detail.contains("History lookup limit reached"));
    assert!(detail.contains("No new scan ran for this call."));
    assert!(!detail.contains("Reason ·"));
    assert!(detail.contains("Esc Back") && !detail.contains("Esc Close"));

    for narrow in [(36, 12), (80, 24)] {
        let frame = view::frame(&app, narrow);
        let narrow_grid = testing::grid(&frame);
        assert_eq!((narrow_grid.width, narrow_grid.height), narrow);
    }

    let mut second = stopped_no_reason;
    second["id"] = json!("part_stop_1");
    let mut two_stopped = start(vec![
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_stop_0",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "deploy"},
                "structured": {"stop": "budget", "found": false}
            }
        }),
        second,
    ]);
    let text = read(&two_stopped);
    assert!(text.contains("History search · 2 calls") && text.contains("2 limited"));

    two_stopped.transcript.messages = vec![json!({
        "type": "assistant",
        "id": "msg_read",
        "finish": "tool-calls",
        "content": [
            {
                "type": "tool",
                "name": "session_control",
                "id": "part_read_0",
                "state": {
                    "status": "completed",
                    "input": {"action": "history", "messageID": "msg_a"},
                    "structured": {"found": true, "messageID": "msg_a"}
                }
            },
            {
                "type": "tool",
                "name": "session_control",
                "id": "part_read_1",
                "state": {
                    "status": "completed",
                    "input": {"action": "history", "messageID": "msg_b"},
                    "structured": {"found": true, "messageID": "msg_b"}
                }
            }
        ]
    })];
    let read_summary = read(&two_stopped);
    assert!(read_summary.contains("Read session history · 2 calls"));
    local(&mut two_stopped, Key::Char('h'));
    let read_root = read(&two_stopped);
    assert!(read_root.contains("Selected group · 2 calls · 2 message reads"));
    assert!(!read_root.contains("msg_a") && !read_root.contains("msg_b"));
}

#[test]
fn mixed_outcomes_later_success_and_states_stay_visible_and_bounded() {
    let mut app = start(vec![
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_unfinished",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "token"},
                "structured": {"found": false, "before": "cursor_secret_1"}
            }
        }),
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_found",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "token", "before": "cursor_secret_1"},
                "structured": {"found": true, "messageID": "msg_hit"}
            }
        }),
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_reused",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "token"},
                "structured": {"found": true, "lookup": "reused", "messageID": "msg_hit"}
            }
        }),
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_limit",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "token"},
                "structured": {"found": false, "stop": "budget", "reason": "Automatic lookup cap"}
            }
        }),
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_miss",
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "absent"},
                "structured": {"found": false, "lookup": "reused"}
            }
        }),
        json!({
            "type": "tool",
            "name": "session_control",
            "id": "part_running",
            "state": {
                "status": "running",
                "input": {"action": "history", "search": "live"}
            }
        }),
    ]);

    let summary = read(&app);
    assert!(summary.contains("Searching session history · 6 calls"));
    assert!(summary.contains("Running · 1 limited · 2 reused"));
    assert!(!summary.contains("cursor_secret_1") && !summary.contains("msg_hit"));

    local(&mut app, Key::Char('h'));
    let root = read(&app);
    assert!(root.contains("Selected group · 6 calls · 3 search terms"));
    assert!(
        root.contains("Unfinished")
            && root.contains("Found")
            && root.contains("Reused hit")
            && root.contains("Limit reached")
            && root.contains("Reused miss")
            && root.contains("Running")
    );
    assert!(!root.contains("cursor_secret_1") && !root.contains("msg_hit"));

    local(&mut app, Key::Enter);
    let attempts = read(&app);
    let u = attempts.find("Unfinished").expect("unfinished attempt");
    let f = attempts.find("Found").expect("found attempt");
    let r = attempts.find("Reused hit").expect("reused attempt");
    let l = attempts.find("Limit reached").expect("limited attempt");
    assert!(u < f && f < r && r < l);
    assert!(attempts.contains("older"));
    assert!(!attempts.contains("cursor_secret_1"));
}

#[test]
fn history_cache_reuses_invalidates_clears_on_session_change_and_enforces_bound() {
    let mut app = start(Vec::new());
    app.id = Some("ses_parent".into());
    app.epoch = "epoch_1".into();
    app.transcript
        .latest(
            "ses_parent",
            "epoch_1",
            json!({
                "sourceEpoch": "epoch_1",
                "watermark": {"aggregateID": "ses_parent", "seq": 1},
                "session": {"id": "ses_parent"},
                "messages": [{
                    "type": "assistant",
                    "id": "msg_calls",
                    "finish": "tool-calls",
                    "content": [call(0, "alpha"), call(1, "beta")]
                }]
            }),
        )
        .expect("load initial snapshot");

    local(&mut app, Key::Char('h'));
    assert_eq!(app.history_cache_state(), Some((1, true, true)));

    for size in [(80, 24), SIZE, (100, 30), SIZE] {
        let _ = view::frame(&app, size);
    }
    assert_eq!(
        app.history_cache_state(),
        Some((1, true, true)),
        "repeated renders and resizes must not rescan transcript"
    );

    local(&mut app, Key::Down);
    local(&mut app, Key::Enter);
    let _ = view::frame(&app, SIZE);
    assert_eq!(
        app.history_cache_state(),
        Some((1, true, true)),
        "navigating reader levels must reuse cached snapshot"
    );
    local(&mut app, Key::Escape);

    app.apply_settings(crate::settings::Settings::with(json!({
        "session": {"grouping": "none"}
    })));
    let _ = view::frame(&app, SIZE);
    assert_eq!(
        app.history_cache_state(),
        Some((2, true, true)),
        "grouping change must invalidate cached snapshot"
    );

    app.transcript
        .latest(
            "ses_parent",
            "epoch_1",
            json!({
                "sourceEpoch": "epoch_1",
                "watermark": {"aggregateID": "ses_parent", "seq": 2},
                "session": {"id": "ses_parent"},
                "messages": [
                    {
                        "type": "assistant",
                        "id": "msg_calls",
                        "finish": "tool-calls",
                        "content": [call(0, "alpha"), call(1, "beta")]
                    },
                    {
                        "type": "assistant",
                        "id": "msg_second",
                        "finish": "tool-calls",
                        "content": [call(2, "gamma")]
                    }
                ]
            }),
        )
        .expect("load refreshed snapshot");
    let updated = read(&app);
    assert_eq!(
        app.history_cache_state(),
        Some((3, true, true)),
        "transcript snapshot revision must invalidate cached snapshot without pointer hashing"
    );
    assert!(updated.contains("Other groups · 2"));

    app.id = Some("ses_other".into());
    let switched = read(&app);
    assert!(switched.contains("Session changed · Esc Close"));
    assert_eq!(
        app.history_cache_state(),
        Some((3, false, false)),
        "session switch must drop cached history snapshot and list"
    );
    local(&mut app, Key::Escape);
    assert!(!app.inspecting());

    let huge_term = "q".repeat(250);
    let huge_reason = "r".repeat(500);
    let many = (0..260)
        .map(|i| {
            json!({
                "type": "tool",
                "name": "session_control",
                "id": format!("part_huge_{i:04}"),
                "state": {
                    "status": "completed",
                    "input": {"action": "history", "search": format!("{huge_term}{i:04}")},
                    "structured": {"stop": "budget", "found": false, "reason": huge_reason}
                }
            })
        })
        .collect::<Vec<_>>();
    let mut oversized = start(many);
    oversized.id = Some("ses_parent".into());
    local(&mut oversized, Key::Char('h'));
    assert_eq!(
        oversized.history_cache_state(),
        Some((1, false, false)),
        "oversized snapshot must not be retained past CACHE_BYTES"
    );
    let rendered = read(&oversized);
    assert!(rendered.contains("Selected group · 260 calls"));
    assert_eq!(
        oversized.history_cache_state(),
        Some((2, false, false)),
        "oversized snapshot remains uncached across renders"
    );
}

#[test]
fn mixed_read_and_stopped_search_uses_neutral_heading_in_both_orders_and_nested() {
    let read_call = |id: &str| {
        json!({
            "type": "tool",
            "name": "session_control",
            "id": id,
            "state": {
                "status": "completed",
                "input": {"action": "history", "messageID": "msg_target", "offset": 0},
                "structured": {"found": true, "lookup": "scan", "messageID": "msg_target"}
            }
        })
    };
    let reused_read = |id: &str| {
        json!({
            "type": "tool",
            "name": "session_control",
            "id": id,
            "state": {
                "status": "completed",
                "input": {"action": "history", "messageID": "msg_target", "offset": 0},
                "structured": {"found": true, "lookup": "reused", "messageID": "msg_target"}
            }
        })
    };
    let stopped_search = |id: &str| {
        json!({
            "type": "tool",
            "name": "session_control",
            "id": id,
            "state": {
                "status": "completed",
                "input": {"action": "history", "search": "deploy"},
                "structured": {"stop": "budget", "reason": "History allowance reached."}
            }
        })
    };
    let stopped_read = |id: &str| {
        json!({
            "type": "tool",
            "name": "session_control",
            "id": id,
            "state": {
                "status": "completed",
                "input": {"action": "history", "messageID": "msg_other", "offset": 0},
                "structured": {"stop": "budget"}
            }
        })
    };

    // Direct: read then stopped search (and reverse order).
    for parts in [
        vec![read_call("part_read"), stopped_search("part_stop")],
        vec![stopped_search("part_stop"), read_call("part_read")],
    ] {
        let mut app = start(parts);
        let text = read(&app);
        assert!(
            text.contains("Session history · 2 calls") && text.contains("1 limited"),
            "mixed read + stopped search must use neutral heading, got:\n{text}"
        );
        assert!(
            !text.contains("Searched session history"),
            "no search executed, got:\n{text}"
        );
        local(&mut app, Key::Char('h'));
        let root = read(&app);
        assert!(root.contains("Selected group · 2 calls · 1 search term · 1 message read"));
        assert!(root.contains("Limit reached") && root.contains("Message read"));
        assert!(!root.contains("msg_target"));
        local(&mut app, Key::Escape);

        // Grouping off splits them into separate single-call rows.
        app.apply_settings(crate::settings::Settings::with(json!({
            "session": {"grouping": "none"}
        })));
        let ungrouped = read(&app);
        assert!(ungrouped.contains("Read session history · 1 call"));
        assert!(
            ungrouped.contains("History search · 1 call") && ungrouped.contains("Limit reached")
        );
        for narrow in [(80, 24), (36, 12)] {
            let grid = testing::grid(&view::frame(&app, narrow));
            assert_eq!((grid.width, grid.height), narrow);
        }
    }

    // Reused read + stopped search.
    let reused_app = start(vec![reused_read("part_reuse"), stopped_search("part_stop")]);
    let reused_text = read(&reused_app);
    assert!(
        reused_text.contains("Session history · 2 calls")
            && reused_text.contains("1 limited · 1 reused"),
        "reused read + stopped search got:\n{reused_text}"
    );
    assert!(!reused_text.contains("Searched session history"));

    // Nested execute combining read + stopped search.
    let nested_app = start(vec![json!({
        "type": "tool",
        "name": "execute",
        "id": "part_exec",
        "state": {
            "status": "completed",
            "structured": {
                "toolCalls": [
                    {
                        "tool": "session_control",
                        "status": "completed",
                        "input": {"action": "history", "messageID": "msg_target", "offset": 0},
                        "structured": {"found": true, "lookup": "scan", "messageID": "msg_target"}
                    },
                    {
                        "tool": "session_control",
                        "status": "completed",
                        "input": {"action": "history", "search": "deploy"},
                        "structured": {"stop": "budget", "reason": "History allowance reached."}
                    }
                ]
            }
        }
    })]);
    let nested_text = read(&nested_app);
    assert!(
        nested_text.contains("Session history · 2 calls") && nested_text.contains("1 limited"),
        "nested mixed group got:\n{nested_text}"
    );
    assert!(!nested_text.contains("Searched session history"));

    // Mixed stopped read + stopped search.
    let both_stopped = start(vec![stopped_read("part_sr"), stopped_search("part_ss")]);
    let both_text = read(&both_stopped);
    assert!(
        both_text.contains("History lookup · 2 calls") && both_text.contains("2 limited"),
        "mixed stopped read + stopped search got:\n{both_text}"
    );
    assert!(!both_text.contains("History search"));

    // Executed search + executed read.
    let mixed_exec = start(vec![read_call("part_r"), call(1, "alpha")]);
    let mixed_exec_text = read(&mixed_exec);
    assert!(
        mixed_exec_text.contains("Session history · 2 calls"),
        "mixed executed group got:\n{mixed_exec_text}"
    );
}
