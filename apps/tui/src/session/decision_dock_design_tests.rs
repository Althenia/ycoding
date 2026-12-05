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

#[test]
fn decision_panel_tokens_match_tui_design_md() {
    let design = include_str!("../../DESIGN.md");
    let front_matter = design
        .strip_prefix("---\n")
        .and_then(|rest| rest.split("\n---\n").next())
        .expect("apps/tui/DESIGN.md front matter");
    let hex_of = |token: &str| {
        front_matter
            .lines()
            .find_map(|line| {
                let trimmed = line.trim();
                let rest = trimmed.strip_prefix(&format!("{token}: \"#"))?;
                rest.strip_suffix('"')
            })
            .unwrap_or_else(|| panic!("missing color token {token} in apps/tui/DESIGN.md"))
    };
    let parse_rgb = |hex: &str| {
        let r = u8::from_str_radix(&hex[0..2], 16).unwrap();
        let g = u8::from_str_radix(&hex[2..4], 16).unwrap();
        let b = u8::from_str_radix(&hex[4..6], 16).unwrap();
        crossterm::style::Color::Rgb { r, g, b }
    };
    for (token, actual) in [
        ("primary", crate::dialog::FOCUSED),
        ("surface-offset", crate::dialog::PANEL),
        ("surface-overlay", crate::chrome::BAND),
        ("text", crate::dialog::TEXT),
        ("text-subdued", crate::dialog::SUBDUED),
        ("border", crate::chrome::BORDER),
        ("on-primary", crate::dialog::FOCUSED_TEXT),
        ("destructive", crate::chrome::ERROR),
        ("on-destructive", crate::chrome::DESTRUCTIVE_TEXT),
        ("warning", crate::chrome::WARNING),
        ("error", crate::chrome::ERROR),
        ("info", crate::chrome::INFO),
    ] {
        assert_eq!(
            actual,
            parse_rgb(hex_of(token)),
            "DESIGN.md token {token} drifted from Rust constant"
        );
    }
}

#[test]
fn short_guardrail_uses_compact_height_aligned_layout_and_deduplicates_shell_details() {
    let size = (120, 36);
    let request = json!({
        "id": "grq_compact",
        "action": "shell",
        "reason": "Deletes a direct child of the home directory",
        "hardReview": true,
        "resources": [
            "rm -rf ~/build-cache && echo done",
            "rm -rf ~/build-cache && echo done"
        ],
        "directories": ["/Users/owner/build-cache", "/Users/owner/build-cache"],
        "ruleIDs": ["standard.review.home-child", "standard.review.home-child"],
        "coordinationEscalation": {
            "reasons": [{"sessionID": "ses_master", "reason": "Escalated for approval"}]
        }
    });
    let app = open(decision::Kind::Guardrail, request, size);
    let panel = crate::review_dialog::layout(&app, size).dialog.panel;
    assert!(
        panel.lines.len() < crate::review_dialog::MAX_ROWS,
        "short guardrail should size to content without blank filler rows (got {} rows)",
        panel.lines.len()
    );
    let buffer = draw(&app, size);
    let rendered = rows(&buffer);
    let dock = &rendered[panel.y..panel.y + panel.lines.len()];
    let text = dock.join("\n");

    let top_rule_y = panel.y;
    assert_eq!(buffer[(3, top_rule_y as u16)].symbol(), "─", "{text}");
    assert_eq!(
        buffer[(3, top_rule_y as u16)].fg,
        Color::from_crossterm(crate::chrome::ERROR),
        "hard guardrail top hairline should use error accent"
    );

    assert_eq!(
        text.matches("rm -rf ~/build-cache && echo done").count(),
        1,
        "duplicate shell command must be collapsed:\n{text}"
    );
    assert_eq!(
        text.matches("/Users/owner/build-cache").count(),
        1,
        "duplicate directory scope must be collapsed:\n{text}"
    );
    assert_eq!(
        text.matches("standard.review.home-child").count(),
        1,
        "duplicate rule ID must be collapsed:\n{text}"
    );
    assert!(
        text.contains("Escalated for approval"),
        "project escalation must be rendered:\n{text}"
    );

    let reason_y = panel.y + find(dock, "Deletes a direct child of the home directory");
    let command_y = panel.y + find(dock, "rm -rf ~/build-cache && echo done");
    let reason_label_x = rendered[reason_y].find("Reason").unwrap();
    let reason_val_x = rendered[reason_y].find("Deletes a direct child").unwrap();
    let command_val_x = rendered[command_y].find("rm -rf ~/build-cache").unwrap();
    assert_eq!(
        reason_val_x, command_val_x,
        "2-column detail values should align vertically:\n{text}"
    );
    assert_eq!(
        buffer[(reason_label_x as u16, reason_y as u16)].fg,
        Color::from_crossterm(crate::dialog::SUBDUED),
        "detail label must use subdued ink"
    );
    assert_eq!(
        buffer[(command_val_x as u16, command_y as u16)].bg,
        Color::from_crossterm(crate::chrome::BAND),
        "shell command should sit on the surface-overlay well"
    );

    let divider_y = panel.y + find(dock, "Hard guardrail · one-time decisions only");
    assert!(
        rendered[divider_y].contains("─"),
        "choice-mode divider should frame the label with a hairline:\n{text}"
    );
    let rule_x = rendered[divider_y].find('─').unwrap();
    assert_eq!(
        buffer[(rule_x as u16, divider_y as u16)].fg,
        Color::from_crossterm(crate::chrome::BORDER)
    );
}

#[test]
fn typed_form_and_question_variants_render_headers_constraints_external_and_assessments() {
    let size = (120, 40);
    let form = json!({
        "id": "frm_rich",
        "title": "Deployment gate",
        "assessment": {
            "mode": "auto",
            "sourceSessionID": "ses_judge",
            "fields": [
                {
                    "key": "replicas",
                    "status": "assessed",
                    "reason": "Recommended safe default",
                    "grades": []
                },
                {
                    "key": "targets",
                    "status": "assessed",
                    "reason": "CLI is verified",
                    "grades": [
                        {"choice": "cli", "confidence": 0.92, "evidence": "Passing build"}
                    ]
                }
            ]
        },
        "fields": [
            {"key": "replicas", "title": "Replica count", "type": "integer", "required": true, "minimum": 1, "maximum": 8},
            {"key": "ratio", "title": "Canary ratio", "type": "number", "minimum": 0.1, "maximum": 1.0},
            {"key": "targets", "title": "Targets", "type": "multiselect", "custom": true, "options": [
                {"value": "cli", "label": "CLI", "description": "Native binary"},
                {"value": "web", "label": "Web"}
            ]},
            {"key": "oauth", "title": "Authorize external", "type": "external", "url": "https://example.test/authorize"}
        ]
    });
    let mut app = open(decision::Kind::Form, form, size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Whole number"), "{rendered}");
    assert!(
        rendered.contains("1 / 4 · Replica count · required"),
        "{rendered}"
    );
    assert!(rendered.contains("min 1"), "{rendered}");
    assert!(rendered.contains("Recommended safe default"), "{rendered}");

    app.edit(Key::Paste("4".into()), size);
    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Number"), "{rendered}");
    assert!(rendered.contains("2 / 4 · Canary ratio"), "{rendered}");

    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(
        rendered.contains("Multiple choice · or type your own"),
        "{rendered}"
    );
    assert!(rendered.contains("92%"), "{rendered}");
    assert!(rendered.contains("Passing build"), "{rendered}");

    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("External action"), "{rendered}");
    assert!(
        rendered.contains("https://example.test/authorize"),
        "{rendered}"
    );
    assert!(rendered.contains("Ctrl+O"), "{rendered}");
    let Action::OpenUrl(url) = app.edit(Key::Ctrl('o'), size) else {
        panic!("Ctrl+O must open the external form URL");
    };
    assert_eq!(url, "https://example.test/authorize");

    let q = question(json!({
        "header": "Cache strategy",
        "question": "Which cache layer should handle retries?",
        "options": choices(&["Warm", "Cold"])
    }));
    let app = open(decision::Kind::Question, q, size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Cache strategy"), "{rendered}");
    assert!(
        rendered.contains("Which cache layer should handle retries?"),
        "{rendered}"
    );
}

#[test]
fn recovery_editor_uses_warning_uncertainty_and_subdued_tools() {
    let size = (120, 36);
    let item = json!({
        "kind": "recovery",
        "itemID": "rev_rec",
        "reason": "restart",
        "payload": {
            "type": "recovery",
            "tools": [{"name": "shell"}, {"name": "edit"}]
        }
    });
    let app = open(decision::Kind::Review, item, size);
    let buffer = draw(&app, size);
    let rendered = rows(&buffer);
    let uncertain_y = find(&rendered, "could not confirm");
    let uncertain_x = rendered[uncertain_y].find("The backend").unwrap();
    assert_eq!(
        buffer[(uncertain_x as u16, uncertain_y as u16)].fg,
        Color::from_crossterm(crate::chrome::WARNING)
    );
    let tool_y = find(&rendered, "shell");
    let tool_x = rendered[tool_y].find("shell").unwrap();
    assert_eq!(
        buffer[(tool_x as u16, tool_y as u16)].fg,
        Color::from_crossterm(crate::dialog::SUBDUED)
    );
}

#[test]
fn settled_and_uncertain_requests_stay_read_only_and_reload_never_restores_actions() {
    let size = (110, 34);
    let request = json!({
        "id": "grq_settle",
        "action": "shell",
        "reason": "Outside repository",
        "hardReview": true,
        "resources": [format!("echo {} tail-marker", "line ".repeat(140))]
    });
    let mut app = open(decision::Kind::Guardrail, request, size);
    app.edit(Key::Tab, size);
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(0));

    app.decisions.clear();
    let settled_layout = crate::review_dialog::layout(&app, size);
    let settled_screen = rows(&draw(&app, size)).join("\n");
    assert!(settled_screen.contains("SETTLED"), "{settled_screen}");
    assert!(
        settled_screen.contains("Read-only · request settled"),
        "{settled_screen}"
    );
    assert!(
        !settled_screen.contains("Enter confirm"),
        "settled request must not advertise Enter confirm:\n{settled_screen}"
    );
    assert!(
        !settled_screen.contains("[▸ Deny]") && !settled_screen.contains("[  Allow once]"),
        "settled request must omit interactive action buttons:\n{settled_screen}"
    );
    assert!(settled_layout.dialog.panel.cursor.is_none());

    assert!(matches!(app.edit(Key::Tab, size), Action::None));
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
    assert!(matches!(app.edit(Key::Enter, size), Action::None));

    let before_scroll = rows(&draw(&app, size)).join("\n");
    assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    assert_ne!(rows(&draw(&app, size)).join("\n"), before_scroll);

    let mut uncertain_app = open(
        decision::Kind::Permission,
        json!({"id": "per_unc", "action": "read", "resources": ["notes/a"]}),
        size,
    );
    let identity = Identity::Decision(uncertain_app.decisions[0].identity.clone());
    uncertain_app.uncertain.insert(identity);
    let unc_screen = rows(&draw(&uncertain_app, size)).join("\n");
    assert!(unc_screen.contains("UNCERTAIN"), "{unc_screen}");
    assert!(
        unc_screen.contains("Read-only · outcome uncertain"),
        "{unc_screen}"
    );
    assert!(!unc_screen.contains("Enter confirm"), "{unc_screen}");
    assert!(!unc_screen.contains("[  Deny]"), "{unc_screen}");
    assert!(matches!(uncertain_app.edit(Key::Tab, size), Action::None));
    assert!(matches!(uncertain_app.edit(Key::Enter, size), Action::None));

    app.establish_decisions(decision::Kind::Guardrail, Vec::new());
    assert!(!matches!(app.modal, Modal::Decision));
    assert!(app.decision_draft.is_none());
}

#[test]
fn decision_block_visual_matrix_captures_standard_narrow_and_restored_states() {
    let capture = |app: &App, size: (usize, usize)| -> String {
        let panel = crate::review_dialog::layout(app, size).dialog.panel;
        let full = rows(&draw(app, size));
        full[panel.y..panel.y + panel.lines.len()]
            .iter()
            .map(|row| {
                row.chars()
                    .skip(panel.x)
                    .take(panel.width)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut guard = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_matrix",
            "action": "shell",
            "reason": "Deletes a direct child of the home directory",
            "hardReview": true,
            "resources": ["rm -rf ~/build-cache && echo done", "rm -rf ~/build-cache && echo done"],
            "directories": ["/Users/owner/build-cache"],
            "ruleIDs": ["standard.review.home-child"]
        }),
        (120, 36),
    );
    let unfocused = capture(&guard, (120, 36));
    assert!(unfocused.contains("[  Deny] [  Allow once] [  Show again] [  Cancel request]"));
    guard.edit(Key::Tab, (120, 36));
    guard.edit(Key::Tab, (120, 36));
    let focused = capture(&guard, (120, 36));
    assert!(focused.contains("[  Deny] [▸ Allow once] [  Show again] [  Cancel request]"));
    guard.decisions.clear();
    let settled = capture(&guard, (120, 36));
    assert!(settled.contains("SETTLED"));
    assert!(settled.contains("Read-only · request settled"));
    assert!(!settled.contains("Enter confirm"));

    let mut perm = open(
        decision::Kind::Permission,
        json!({
            "id": "per_matrix",
            "action": "edit",
            "reason": "Modifies configuration outside workspace",
            "resources": ["~/.config/ycoding/cli.json"],
            "save": ["~/.config/ycoding/*"]
        }),
        (120, 36),
    );
    perm.edit(Key::Tab, (120, 36));
    let perm_view = capture(&perm, (120, 36));
    assert!(perm_view.contains("[▸ Deny] [  Allow once] [  Allow for this Session]"));

    let mut ques = open(
        decision::Kind::Question,
        question(json!({
            "header": "Release channel",
            "question": "Which channel should publish the verified archive?",
            "options": choices(&["Stable", "Canary"])
        })),
        (120, 36),
    );
    ques.edit(Key::Down, (120, 36));
    ques.edit(Key::Down, (120, 36));
    ques.edit(Key::Paste("internal-preview".into()), (120, 36));
    let ques_view = capture(&ques, (120, 36));
    assert!(ques_view.starts_with("   ─"), "{ques_view}");
    assert!(
        ques_view.contains("Session ses_design · Request qst_design"),
        "{ques_view}"
    );
    assert!(ques_view.contains("internal-preview"));
    assert!(ques_view.contains("[  Reply] [  Reject question]"));

    let mut narrow = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_narrow",
            "action": "shell",
            "reason": "Runs outside workspace",
            "hardReview": false,
            "resources": ["rsync -av ./dist /srv/release/v1 && chmod -R 755 /srv/release/v1 && echo ok"],
            "directories": ["/srv/release/v1"],
            "ruleIDs": ["standard.review.outside-repo"]
        }),
        (38, 14),
    );
    narrow.edit(Key::Tab, (38, 14));
    narrow.edit(Key::PageDown, (38, 14));
    let narrow_view = capture(&narrow, (38, 14));
    assert!(narrow_view.contains("[▸ Deny]"));
    assert!(narrow_view.contains("Enter confirm"));

    let short_form = open(decision::Kind::Form, long_form(), (160, 16));
    let short_view = capture(&short_form, (160, 16));
    assert!(short_view.contains("[  Reply] [  Cancel request]"));
    assert!(short_view.contains("Enter confirm"));
}
