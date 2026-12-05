use super::*;
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use ratatui_crossterm::FromCrossterm as _;

const LONG: &str = "The bug folder belongs to macOS user `owner` (files 0600, dirs 0700). This session runs as `runner`, so I can read file sizes but not core.redb, log/ or analytics/. What I can already see: core.redb is exactly 60 GiB + 4 KiB, the store's family budget is 64 GiB, and core.redb.storage-recovery.lock was created at 07:10, which means startup took the crash-recovery path. That path asks the budget for a second full-size copy of the database (60 + 60 GiB > 64 GiB), so it refuses every boot. To find out what filled 60 GiB, I need a readable copy. On APFS this command clones the folder without using extra disk space:\n\n    sudo cp -Rc /srv/sample/store /tmp/bug-copy && sudo chown -R runner /tmp/bug-copy\n\nAfter that I only read the copy; nothing in the original folder changes. Which access should I use?";

fn render_decision(
    kind: decision::Kind,
    mut item: Value,
    size: (usize, usize),
    light: bool,
) -> Buffer {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_design".into()),
    );
    app.online = true;
    app.fresh = true;
    app.system_light = light;
    item["sessionID"] = json!("ses_design");
    app.establish_decisions(
        kind,
        vec![decision::Pending::parse(kind, "ses_design", &item).unwrap()],
    );
    app.open_decision(app.decisions[0].clone());
    app.edit(Key::Tab, size);
    let mut terminal = Terminal::new(TestBackend::new(size.0 as u16, size.1 as u16)).unwrap();
    terminal
        .draw(|frame| terminal::render_screen(frame, &view::frame(&app, size), false))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn rows(buffer: &Buffer) -> Vec<String> {
    buffer
        .content
        .chunks(buffer.area.width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

fn session() -> App {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_design".into()),
    );
    app.online = true;
    app.fresh = true;
    app.transcript.info = json!({"id":"ses_design","title":"Design fixture"});
    app.transcript.messages = vec![
        json!({"id":"msg_design","type":"user","text":"Transcript stays above","time":{"created":1}}),
    ];
    app
}

fn open(kind: decision::Kind, mut item: Value, size: (usize, usize)) -> App {
    let mut app = session();
    if item.get("sessionID").is_none() {
        item["sessionID"] = json!("ses_design");
    }
    app.establish_decisions(
        kind,
        vec![decision::Pending::parse(kind, "ses_design", &item).unwrap()],
    );
    if kind == decision::Kind::Review {
        crate::composer::open_reviews(&mut app);
    } else {
        app.modal = Modal::Decisions(0);
    }
    app.edit(Key::Enter, size);
    assert!(matches!(app.modal, Modal::Decision));
    app
}

fn draw(app: &App, size: (usize, usize)) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(size.0 as u16, size.1 as u16)).unwrap();
    terminal
        .draw(|frame| terminal::render_screen(frame, &view::frame(app, size), false))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn long_form() -> Value {
    json!({"id":"frm_long","title":"Questions","fields":[{"key":"access","title":"Read access to bug data",
        "type":"string","required":true,"description":LONG,"custom":true,"options":[
            {"value":"clone","label":"Run the clone command","description":"Clone with APFS copy-on-write"},
            {"value":"sizes","label":"Use file sizes only"}]}]})
}

fn question(question: Value) -> Value {
    json!({"id":"qst_design","questions":[question]})
}

fn choices(labels: &[&str]) -> Vec<Value> {
    labels
        .iter()
        .map(|label| json!({"label":label,"description":format!("Use {label} next")}))
        .collect()
}

fn find(rows: &[String], text: &str) -> usize {
    rows.iter()
        .position(|row| row.contains(text))
        .unwrap_or_else(|| panic!("{text:?} is not rendered:\n{}", rows.join("\n")))
}

#[test]
fn decision_buttons_pack_and_focus_independently() {
    use decision::Kind::*;
    let size = (110, 48);
    for (kind, item, labels) in [
        (
            Question,
            question(json!({"question":"Which note?"})),
            ["Reply", "Reject question"],
        ),
        (
            Guardrail,
            json!({"id":"grq_panel","action":"inspect","reason":"Outside the workspace","hardReview":true}),
            ["Deny", "Allow once"],
        ),
        (
            Permission,
            json!({"id":"per_panel","action":"read","resources":["notes/sample.md"],"save":["notes/*"]}),
            ["Deny", "Allow once"],
        ),
    ] {
        let mut app = open(kind, item, size);
        let pending = rows(&draw(&app, size));
        let first = format!("[  {}]", labels[0]);
        let second = format!("[  {}]", labels[1]);
        let y = find(&pending, &first);
        assert_eq!(y, find(&pending, &second));
        app.edit(Key::Tab, size);
        let focused = draw(&app, size);
        let screen = rows(&focused);
        let first = format!("[▸ {}]", labels[0]);
        let column = |text: &str| {
            let at = screen[y]
                .find(text)
                .unwrap_or_else(|| panic!("{text} is not on row {y}:\n{}", screen.join("\n")));
            screen[y][..at].chars().count()
        };
        let (x, next) = (column(&first), column(&second));
        assert_eq!(next, x + first.chars().count() + 1);
        assert_ne!(
            focused[(x as u16, y as u16)].bg,
            focused[(next as u16, y as u16)].bg
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: y,
                    col: next - 1
                },
                size
            ),
            Action::None
        ));
        assert!(rows(&draw(&app, size))[y].contains(&first));
        assert!(matches!(
            app.edit(Key::Click { row: y, col: next }, size),
            Action::None
        ));
        let focused_second = format!("[▸ {}]", labels[1]);
        assert!(rows(&draw(&app, size))[y].contains(&focused_second));
        app.edit(Key::BackTab, size);
        assert!(rows(&draw(&app, size))[y].contains(&first));
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        assert!(panel.lines.len() <= 13);
        assert!(find(&pending, "Transcript stays above") < panel.y);
    }
}

#[test]
fn narrow_decisions_preserve_wrapped_details_and_action_scope() {
    let size = (24, 16);
    let mut app = open(
        decision::Kind::Permission,
        json!({"id":"per_narrow","action":"read","resources":["scope/first","scope/last"],"save":["scope/*"]}),
        size,
    );
    for _ in 0..3 {
        assert!(matches!(app.edit(Key::Tab, size), Action::None));
    }
    let focused = rows(&draw(&app, size)).join("\n");
    assert!(focused.contains("[▸ Allow for this]"), "{focused}");
    assert!(focused.contains("[  Session       ]"), "{focused}");
    assert!(focused.contains("Enter confirm"), "{focused}");
    let mut seen = String::new();
    for _ in 0..40 {
        seen.push_str(&rows(&draw(&app, size)).join("\n"));
        assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    }
    for text in [
        "scope/first",
        "scope/last",
        "scope/*",
        "per_narrow",
        "Permission · allow",
    ] {
        assert!(seen.contains(text), "missing {text}");
    }
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("focused permission should produce the existing typed action");
    };
    assert_eq!(call.operation, "session.permission.reply");
    assert_eq!(call.request["payload"]["reply"], "always");
}

#[test]
fn live_permission_dock_separates_context_actions_and_shortcuts() {
    let buffer = render_decision(
        decision::Kind::Permission,
        json!({"id":"per_design","action":"read","resources":["notes/sample.md"]}),
        (110, 32),
        false,
    );
    let rows = rows(&buffer);
    let title_y = find(&rows, "Permission request");
    assert!(
        rows[title_y].contains("LIVE REQUEST"),
        "{}",
        rows.join("\n")
    );
    let target_y = find(&rows, "notes/sample.md");
    let choice_y = find(&rows, "Permission · allow or deny");
    let deny_y = find(&rows, "▸ Deny");
    let keys_y = find(&rows, "Enter confirm");
    assert!(title_y < target_y && target_y < choice_y && choice_y < deny_y && deny_y < keys_y);
    let deny_x = rows[deny_y].find('▸').unwrap();
    assert_eq!(
        buffer[(deny_x as u16, deny_y as u16)].bg,
        Color::from_crossterm(crate::chrome::ERROR)
    );
}

#[test]
fn compact_question_keeps_explicit_confirmation_visible() {
    for width in [20, 24] {
        let frame = render_decision(
            decision::Kind::Question,
            json!({"id":"ques_design","questions":[{"question":"Which path?","options":[{"label":"Notes"}]}]}),
            (width, 7),
            false,
        );
        let rendered = rows(&frame).join("\n");
        assert!(rendered.contains("▸ Reply"), "{rendered}");
        assert!(rendered.contains("Enter confirm"), "{rendered}");
        assert!(!rendered.contains("Enter send"), "{rendered}");
    }
}

#[test]
fn open_question_and_free_form_render_plain_text_fields() {
    for (kind, request, moves) in [
        (
            decision::Kind::Question,
            json!({"id":"ques_other","questions":[{"question":"Which fruit?","options":[{"label":"Apple"},{"label":"Banana"}]}]}),
            2,
        ),
        (
            decision::Kind::Question,
            json!({"id":"ques_text","questions":[{"question":"What should happen next?"}]}),
            0,
        ),
        (
            decision::Kind::Form,
            json!({"id":"form_text","title":"Questions","fields":[{"key":"answer","title":"Answer","type":"string"}]}),
            0,
        ),
    ] {
        let size = (100, 28);
        let mut app = open(kind, request, size);
        for _ in 0..moves {
            app.edit(Key::Down, size);
        }
        app.edit(Key::Paste("plain answer".into()), size);
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        let row = panel
            .lines
            .iter()
            .position(|line| line.text.contains("plain answer"))
            .unwrap();
        assert_eq!(panel.lines[row].text.trim(), "plain answer");
        assert_eq!(
            panel.cursor,
            Some((crate::dock::INSET + "plain answer".len(), panel.y + row))
        );
    }
}

#[test]
fn selected_reply_uses_readable_ink_in_the_default_light_theme() {
    let frame = render_decision(
        decision::Kind::Question,
        json!({"id":"ques_light","questions":[{"question":"Which path?","options":[{"label":"Notes"}]}]}),
        (100, 28),
        true,
    );
    let (y, x) = rows(&frame)
        .iter()
        .enumerate()
        .find_map(|(y, row)| row.find("▸ Reply").map(|x| (y as u16, x as u16)))
        .unwrap();
    assert_eq!(frame[(x, y)].bg, Color::Rgb(0x3b, 0x7d, 0xd8));
    assert_eq!(frame[(x, y)].fg, Color::Rgb(0, 0, 0));
}

#[test]
fn ask_dock_shares_the_subagents_dock_frame_and_keeps_the_transcript_visible() {
    for (size, rows_expected) in [((160, 48), 13), ((80, 24), 12), ((160, 16), 7)] {
        let app = open(decision::Kind::Form, long_form(), size);
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        assert_eq!(panel.lines.len(), rows_expected, "{size:?} dock rows");
        assert_eq!(
            panel.y + panel.lines.len(),
            size.1 - 3,
            "{size:?} dock bottom"
        );
        assert!(
            panel.y > 3,
            "{size:?} the transcript keeps rows above the dock"
        );
        let buffer = draw(&app, size);
        let rendered = rows(&buffer);
        if size.1 >= 24 {
            assert!(find(&rendered, "Transcript stays above") < panel.y);
        }
        let heading = find(&rendered, "Questions");
        assert_eq!(buffer[(3, heading as u16)].symbol(), "Q");
        for y in panel.y..panel.y + panel.lines.len() {
            for x in (0..3).chain(panel.width - 4..panel.width) {
                assert_eq!(
                    buffer[(x as u16, y as u16)].symbol(),
                    " ",
                    "{size:?} gutter cell {x},{y}:\n{}",
                    rendered.join("\n")
                );
            }
        }
    }
}

#[test]
fn long_question_reads_in_sections_with_its_options_visible() {
    for size in [(160, 48), (80, 24)] {
        let app = open(decision::Kind::Form, long_form(), size);
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        let rendered = rows(&draw(&app, size));
        let dock: Vec<String> = rendered[panel.y..panel.y + panel.lines.len()]
            .iter()
            .map(|row| row.chars().take(panel.width).collect())
            .collect();
        let dock = &dock[..];
        let text = dock.join("\n");
        let description = find(dock, "The bug folder belongs");
        let position = dock
            .iter()
            .position(|row| row.contains("1–") && row.contains(" of "));
        assert!(position.is_some(), "{size:?} scroll position:\n{text}");
        let choice = find(dock, "Single choice · or type your own");
        let first = find(dock, "[ ] Run the clone command");
        let order = [
            description,
            position.unwrap(),
            choice,
            first,
            find(dock, "[ ] Use file sizes only"),
            find(dock, "Other"),
            find(dock, "Reply"),
            find(dock, "Cancel request"),
            find(dock, "Enter confirm"),
        ];
        assert!(
            order.is_sorted(),
            "{size:?} section order {order:?}:\n{text}"
        );
        for pair in dock.windows(2) {
            let last = pair[0].trim_end().rsplit(' ').next().unwrap_or_default();
            let next = pair[1].trim_start().split(' ').next().unwrap_or_default();
            let joined = format!("{last}{next}");
            assert!(
                last.is_empty()
                    || next.is_empty()
                    || !last.ends_with(char::is_alphanumeric)
                    || !next.starts_with(char::is_alphanumeric)
                    || !LONG.contains(&joined),
                "{size:?} breaks {joined:?} mid-word:\n{text}"
            );
        }
        let hints = dock
            .iter()
            .filter(|row| {
                ["confirm", "Space", "PgUp", "Esc"]
                    .iter()
                    .any(|hint| row.contains(hint))
            })
            .count();
        assert_eq!(hints, 1, "{size:?} one hint row:\n{text}");
        assert!(dock[order[8]].contains("Enter confirm"), "{text}");
        assert!(dock.len() <= 13, "{size:?} {} rows:\n{text}", dock.len());
        if size.1 >= 48 {
            assert!(
                dock[order[8] + 1..].iter().all(|row| row.trim().is_empty()),
                "{text}"
            );
        }
    }
}

#[test]
fn ask_choice_label_states_how_each_request_is_answered() {
    use decision::Kind::*;
    let review = |kind: &str, payload: Value| json!({"kind":kind,"itemID":"rev_design","reason":"disabled","payload":payload});
    let mut deferred =
        question(json!({"question":"Which folder?","options":choices(&["notes","docs"])}));
    deferred["type"] = json!("question");
    let cases = [
        (
            Question,
            question(json!({"question":"Release name?"})),
            "Free text",
        ),
        (
            Question,
            question(json!({"question":"Which folder?","options":choices(&["notes","docs"])})),
            "Single choice · or type your own",
        ),
        (
            Question,
            question(
                json!({"question":"Which folder?","custom":false,"options":choices(&["notes","docs"])}),
            ),
            "Single choice",
        ),
        (
            Question,
            question(
                json!({"question":"Which checks?","multiple":true,"options":choices(&["unit","lint"])}),
            ),
            "Multiple choice · or type your own",
        ),
        (
            Form,
            json!({"id":"frm_design","title":"Release setup","fields":[
            {"key":"name","title":"Release name","type":"string"},
            {"key":"publish","title":"Publish now","type":"boolean"},
            {"key":"targets","title":"Targets","type":"multiselect","options":[{"value":"cli","label":"CLI"}]}]}),
            "Free text",
        ),
        (
            Permission,
            json!({"id":"per_design","action":"read","resources":["notes/a"],"save":["notes/*"]}),
            "Permission · allow or deny",
        ),
        (
            Guardrail,
            json!({"id":"grq_design","action":"shell","reason":"Outside the workspace","hardReview":false}),
            "Guardrail · allow or deny",
        ),
        (
            Guardrail,
            json!({"id":"grq_hard","action":"shell","reason":"Deletes a home child","hardReview":true}),
            "Hard guardrail · one-time decisions only",
        ),
        (
            Review,
            review(
                "guardrail",
                json!({"type":"guardrail","action":"shell","reason":"Outside","hardReview":true}),
            ),
            "Hard guardrail · one-time decisions only",
        ),
        (
            Review,
            review("question", deferred),
            "Single choice · or type your own",
        ),
        (
            ChildQuestion,
            json!({"sessionID":"ses_child","parentID":"ses_design","question":{"id":"ques_child","text":"Which path?"}}),
            "Free text",
        ),
        (
            Review,
            review(
                "recovery",
                json!({"type":"recovery","tools":[{"name":"write"}]}),
            ),
            "Recovery · continue or stop",
        ),
    ];
    for (kind, item, label) in cases {
        let size = (120, 40);
        let app = open(kind, item, size);
        let rendered = rows(&draw(&app, size)).join("\n");
        assert!(
            rendered.contains(label),
            "{kind:?} missing {label}:\n{rendered}"
        );
        if kind == Form {
            assert!(rendered.contains("1 / 3 · Release name"), "{rendered}");
        }
        if kind == Review {
            assert!(rendered.contains("REVIEW BOX"), "{rendered}");
        }
    }
}

#[test]
fn clicking_a_choice_row_selects_it_without_confirming() {
    let size = (120, 40);
    let mut app = open(
        decision::Kind::Question,
        question(
            json!({"question":"Which folder?","options":choices(&["notes","docs","scratch"])}),
        ),
        size,
    );
    let frame = view::frame(&app, size);
    let (row, col) = frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.text
                .find("[ ] docs")
                .map(|at| (row, terminal::cell_width(&line.text[..at])))
        })
        .expect("the docs choice is listed");
    assert!(matches!(
        app.edit(Key::Click { row, col }, size),
        Action::None
    ));
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("▸ [x] docs"), "{rendered}");
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    app.edit(Key::Tab, size);
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("Reply must send the clicked choice");
    };
    assert_eq!(call.operation, "session.question.reply");
    assert_eq!(call.request["payload"]["answers"], json!([["docs"]]));
}

#[test]
fn moving_between_choices_keeps_the_description_position() {
    let size = (80, 24);
    let mut app = open(decision::Kind::Form, long_form(), size);
    app.edit(Key::PageDown, size);
    let position = |app: &App| {
        rows(&draw(app, size))
            .into_iter()
            .find(|row| row.contains("–") && row.contains(" of "))
    };
    let paged = position(&app);
    assert!(paged.is_some(), "{}", rows(&draw(&app, size)).join("\n"));
    app.edit(Key::Down, size);
    assert_eq!(position(&app), paged);
    assert!(
        rows(&draw(&app, size))
            .join("\n")
            .contains("▸ [ ] Use file sizes only")
    );
}

#[test]
fn decision_panel_stays_within_thirteen_rows_with_buttons_below_choices() {
    let item = question(json!({"question":"Which folder?","options":choices(&["notes","docs"])}));
    for size in [(160, 48), (80, 24)] {
        let app = open(decision::Kind::Question, item.clone(), size);
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        assert!(
            panel.lines.len() <= 13,
            "{size:?} {} rows",
            panel.lines.len()
        );
        let dock: Vec<String> = rows(&draw(&app, size))[panel.y..panel.y + panel.lines.len()]
            .iter()
            .map(|row| row.chars().take(panel.width).collect())
            .collect();
        let other = find(&dock, "[ ] Other");
        let reply = find(&dock, "Reply");
        assert!(reply > other, "{}", dock.join("\n"));
        assert!(
            find(&dock, "Enter confirm") > reply,
            "{size:?}:\n{}",
            dock.join("\n")
        );
    }
    let permission = json!({"id":"per_tall","action":"read","resources":["notes/a"]});
    let app = open(decision::Kind::Permission, permission, (160, 48));
    let panel = crate::review_dialog::layout(&app, (160, 48)).dialog.panel;
    let rendered = rows(&draw(&app, (160, 48)));
    let dock = &rendered[panel.y..panel.y + panel.lines.len()];
    assert!(panel.lines.len() <= 13, "{}", dock.join("\n"));
    let label = find(dock, "Permission · allow or deny");
    let deny = find(dock, "[  Deny]");
    assert!(label < deny, "{}", dock.join("\n"));
    assert_eq!(deny, find(dock, "[  Allow once]"), "{}", dock.join("\n"));
    assert!(
        find(dock, "notes/a") < label,
        "the resource is visible above the choice label:\n{}",
        dock.join("\n")
    );
}
