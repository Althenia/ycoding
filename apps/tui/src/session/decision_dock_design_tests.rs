use super::*;
use crate::testing::Grid as Buffer;
use iocraft::Color;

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
    crate::testing::grid(&view::frame(&app, size))
}

fn rows(buffer: &Buffer) -> Vec<String> {
    buffer.rows()
}

fn column(line: &str, text: &str) -> usize {
    let at = line
        .find(text)
        .unwrap_or_else(|| panic!("missing {text:?} in {line:?}"));
    terminal::cell_width(&line[..at])
}

fn region(buffer: &Buffer, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<String> {
    assert!(x + w <= buffer.width && y + h <= buffer.height);
    (y..y + h)
        .map(|row| {
            let mut text = String::new();
            let mut col = x;
            while col < x + w {
                let glyph = buffer.row(row)[col].symbol();
                text.push_str(glyph);
                col += terminal::cell_width(glyph).max(1);
            }
            assert_eq!(col, x + w, "crop bisects a wide glyph on row {row}");
            text
        })
        .collect()
}

fn dock_rows(buffer: &Buffer, panel: &crate::dialog::Panel) -> Vec<String> {
    region(buffer, (panel.x, panel.y, panel.width, panel.lines.len()))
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
    app.transcript.info =
        json!({"id":"ses_design","title":"Design fixture","location":{"directory":"/sample"}});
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
        assert!(app.review_oldest());
    } else {
        app.dock_live_decision();
    }
    assert!(matches!(app.modal, Modal::Decision));
    let _ = size;
    app
}

fn draw(app: &App, size: (usize, usize)) -> Buffer {
    crate::testing::grid(&view::frame(app, size))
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
            json!({"id":"grq_panel","action":"inspect","reason":"Outside the workspace"}),
            ["[n] Deny", "[y] Allow once"],
        ),
        (
            Permission,
            json!({"id":"per_panel","action":"read","resources":["notes/sample.md"],"save":["notes/*"]}),
            ["[n] Deny", "[y] Allow once"],
        ),
    ] {
        let mut app = open(kind, item, size);
        let pending = rows(&draw(&app, size));
        let pair = format!("{}   {}", labels[0], labels[1]);
        let y = find(&pending, &pair);
        assert!(!pending[y].contains('▸'));
        let x = column(&pending[y], labels[0]);
        let next = column(&pending[y], labels[1]);
        assert_eq!(next, x + terminal::cell_width(labels[0]) + 3);
        assert_eq!(x, 2 + crate::dock::INSET);
        let selected = |app: &App| app.decision_draft.as_ref().unwrap().selected;
        let panel_bg = draw(&app, size)[(x as u16, y as u16)].bg;
        for col in [x - 1, next - 3, next - 2, next - 1] {
            assert!(matches!(
                app.edit(Key::Click { row: y, col }, size),
                Action::None
            ));
            assert_eq!(selected(&app), None, "blank cell {col} selected a reply");
        }
        app.edit(Key::Tab, size);
        assert_eq!(selected(&app), Some(0));
        let focused = draw(&app, size);
        assert_eq!(rows(&focused)[y], pending[y], "selection adds no glyph");
        assert!(
            focused[(x as u16, y as u16)].bold,
            "the selected action is bold"
        );
        assert!(!focused[(next as u16, y as u16)].bold);
        assert_ne!(
            focused[(x as u16, y as u16)].fg,
            focused[(next as u16, y as u16)].fg,
            "the selected action takes its colour"
        );
        for col in [x - 1, x, next] {
            assert_eq!(
                focused[(col as u16, y as u16)].bg,
                panel_bg,
                "actions are never filled"
            );
        }
        for col in next - 3..next {
            assert!(matches!(
                app.edit(Key::Click { row: y, col }, size),
                Action::None
            ));
            assert_eq!(
                selected(&app),
                Some(0),
                "the spacing between labels is not a target"
            );
        }
        assert!(matches!(
            app.edit(Key::Click { row: y, col: next }, size),
            Action::None
        ));
        assert_eq!(selected(&app), Some(1));
        assert!(draw(&app, size)[(next as u16, y as u16)].bold);
        app.edit(Key::BackTab, size);
        assert_eq!(selected(&app), Some(0));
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
    let rendered = rows(&draw(&app, size));
    let row = rendered
        .iter()
        .position(|line| line.trim() == "Session")
        .unwrap();
    let end = column(&rendered[row], "Session") + "Session".len();
    assert!(matches!(
        app.edit(Key::Click { row, col: end }, size),
        Action::None
    ));
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
    for _ in 0..3 {
        assert!(matches!(app.edit(Key::Tab, size), Action::None));
    }
    let focused = rows(&draw(&app, size)).join("\n");
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(2));
    assert!(focused.contains("Allow for this"), "{focused}");
    assert!(!focused.contains('▸'), "{focused}");
    assert!(focused.contains("Enter confirm"), "{focused}");
    let mut seen = String::new();
    for _ in 0..40 {
        seen.push_str(&rows(&draw(&app, size)).join("\n"));
        assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    }
    for text in ["scope/first", "scope/last", "scope/*", "Permission"] {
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
    let title_y = find(&rows, "Permission · read");
    assert!(
        rows[title_y].contains("LIVE REQUEST"),
        "{}",
        rows.join("\n")
    );
    let target_y = find(&rows, "notes/sample.md");
    let deny_y = find(&rows, "[n] Deny   [y] Allow once");
    let keys_y = find(&rows, "Enter confirm");
    assert!(title_y < target_y && target_y < deny_y && deny_y < keys_y);
    for (above, below) in [(title_y, target_y), (target_y, deny_y), (deny_y, keys_y)] {
        assert!(
            rows[above + 1..below]
                .iter()
                .any(|row| row.trim().trim_matches('│').trim().is_empty()),
            "sections need one blank row between them:\n{}",
            rows.join("\n")
        );
    }
    let deny_x = column(&rows[deny_y], "Deny");
    let deny = &buffer[(deny_x as u16, deny_y as u16)];
    assert_eq!(deny.fg, crate::testing::rgb(crate::chrome::ERROR));
    assert!(deny.bold);
    assert_eq!(
        deny.bg,
        buffer[((deny_x - 4) as u16, deny_y as u16)].bg,
        "the destructive action is bold terracotta text, never a filled button"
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
        let reply = find(&rows(&frame), "Reply");
        let x = column(&rows(&frame)[reply], "Reply");
        assert_eq!(
            frame[(x as u16, reply as u16)].fg,
            crate::testing::rgb(crate::chrome::ACTIVE),
            "the focused action uses active ink: {rendered}"
        );
        assert_eq!(
            frame[(x as u16, reply as u16)].bg,
            crate::testing::rgb(crate::dialog::PANEL),
            "never a filled button: {rendered}"
        );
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
        assert_eq!(
            panel.lines[row].text.trim().trim_matches('│').trim(),
            "plain answer"
        );
        assert_eq!(panel.x, 2);
        let x = panel.x + crate::dock::INSET;
        let y = panel.y + row;
        let caret = x + terminal::cell_width("plain answer");
        assert_eq!(panel.cursor, Some((caret, y)));
        let frame = view::frame(&app, size);
        assert_eq!(frame.cursor, Some((caret as u16, y as u16)));
        assert_eq!(
            column(&rows(&crate::testing::grid(&frame))[y], "plain answer"),
            x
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
        .find_map(|(y, row)| {
            row.find("Reply   Reject")
                .map(|x| (y as u16, terminal::cell_width(&row[..x]) as u16))
        })
        .unwrap();
    assert!(frame[(x, y)].bold);
    assert_eq!(
        frame[(x, y)].fg,
        Color::Rgb { r: 6, g: 97, b: 74 },
        "the selected reply uses the light theme's active ink"
    );
    assert_eq!(
        frame[(x, y)].bg,
        Color::Rgb {
            r: 255,
            g: 255,
            b: 255
        },
        "on the light panel, never a filled button"
    );
}

#[test]
fn ask_dock_shares_the_subagents_dock_frame_and_keeps_the_transcript_visible() {
    for (size, rows_expected) in [((160, 48), 13), ((80, 24), 13), ((160, 16), 8)] {
        let app = open(decision::Kind::Form, long_form(), size);
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        assert_eq!(panel.lines.len(), rows_expected, "{size:?} dock rows");
        assert_eq!(
            panel.y + panel.lines.len(),
            size.1 - crate::atelier::bar_rows(size.1) - crate::view::docked_composer_rows(size.1),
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
        assert_eq!(buffer[((panel.x + 3) as u16, heading as u16)].symbol(), "Q");
        for y in panel.y..panel.y + panel.lines.len() {
            for x in [
                panel.x,
                panel.x + 2,
                panel.x + panel.width - 4,
                panel.x + panel.width - 3,
                panel.x + panel.width - 1,
            ] {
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
        let dock = dock_rows(&draw(&app, size), &panel);
        let dock = &dock[..];
        let text = dock.join("\n");
        let description = find(dock, "The bug folder belongs");
        let position = dock
            .iter()
            .position(|row| row.contains("1–") && row.contains(" of "));
        assert!(position.is_some(), "{size:?} scroll position:\n{text}");
        let first = find(dock, "Run the clone command");
        assert!(
            dock[first].contains("Clone with APFS copy-on-write"),
            "{text}"
        );
        let order = [
            description,
            position.unwrap(),
            first,
            find(dock, "Use file sizes only"),
            find(dock, "Reply   Cancel request"),
            find(dock, "Enter confirm"),
        ];
        assert!(!text.contains("[ ]") && !text.contains('▸'), "{text}");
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
        assert!(dock[order[5]].contains("Enter confirm"), "{text}");
        assert!(dock.len() <= 13, "{size:?} {} rows:\n{text}", dock.len());
        if size.1 >= 48 {
            assert!(
                dock[order[5] + 1..].iter().all(|row| row.trim().is_empty()),
                "{text}"
            );
        }
    }
}

#[test]
fn header_states_the_kind_and_what_is_asked() {
    use decision::Kind::*;
    let review = |kind: &str, payload: Value| json!({"kind":kind,"itemID":"rev_design","reason":"disabled","payload":payload});
    let mut deferred =
        question(json!({"question":"Which folder?","options":choices(&["notes","docs"])}));
    deferred["type"] = json!("question");
    let cases = [
        (
            Question,
            question(json!({"question":"Release name?"})),
            "Question · free text",
        ),
        (
            Question,
            question(json!({"question":"Which folder?","options":choices(&["notes","docs"])})),
            "Question · choose one",
        ),
        (
            Question,
            question(
                json!({"question":"Which folder?","custom":false,"options":choices(&["notes","docs"])}),
            ),
            "Question · choose one",
        ),
        (
            Question,
            question(
                json!({"question":"Which checks?","multiple":true,"options":choices(&["unit","lint"])}),
            ),
            "Question · choose any",
        ),
        (
            Form,
            json!({"id":"frm_design","title":"Release setup","fields":[
            {"key":"name","title":"Release name","type":"string"},
            {"key":"publish","title":"Publish now","type":"boolean"},
            {"key":"targets","title":"Targets","type":"multiselect","options":[{"value":"cli","label":"CLI"}]}]}),
            "Form · field 1 of 3",
        ),
        (
            Permission,
            json!({"id":"per_design","action":"read","resources":["notes/a"],"save":["notes/*"]}),
            "Permission · read",
        ),
        (
            Guardrail,
            json!({"id":"grq_design","action":"shell","reason":"Outside the workspace","ruleIDs":["outside-repo"]}),
            "Guardrail · outside-repo",
        ),
        (
            Guardrail,
            json!({"id":"grq_legacy","action":"shell","reason":"Deletes a home child","hardReview":true}),
            "Guardrail",
        ),
        (
            Review,
            review(
                "guardrail",
                json!({"type":"guardrail","action":"shell","reason":"Outside"}),
            ),
            "Guardrail",
        ),
        (
            Review,
            review("question", deferred),
            "Question · choose one",
        ),
        (
            ChildQuestion,
            json!({"sessionID":"ses_child","parentID":"ses_design","question":{"id":"ques_child","text":"Which path?"}}),
            "Subagent question · free text",
        ),
        (
            Review,
            review(
                "recovery",
                json!({"type":"recovery","tools":[{"name":"write"}]}),
            ),
            "Restart recovery",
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
            assert!(rendered.contains("Release name"), "{rendered}");
        }
        for legacy in [
            "Hard guardrail",
            "allow or deny",
            "Single choice",
            "[ ]",
            "▸",
        ] {
            assert!(
                !rendered.contains(legacy),
                "{kind:?} shows {legacy}:\n{rendered}"
            );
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
                .find("docs")
                .map(|at| (row, terminal::cell_width(&line.text[..at])))
        })
        .expect("the docs choice is listed");
    assert!(matches!(
        app.edit(Key::Click { row, col }, size),
        Action::None
    ));
    let field = app
        .decision_draft
        .as_ref()
        .unwrap()
        .structured
        .as_ref()
        .unwrap();
    let (listed, focused) = field.choices();
    assert_eq!(focused, 1);
    assert!(listed[1].selected && !listed[0].selected);
    let buffer = draw(&app, size);
    assert_eq!(
        buffer[(col as u16, row as u16)].bg,
        crate::testing::rgb(crate::dialog::PANEL),
        "a chosen option is marked, not filled"
    );
    assert_eq!(buffer[((col - 2) as u16, row as u16)].symbol(), "●");
    let edge = &buffer[((col - 4) as u16, row as u16)];
    assert_eq!(edge.symbol(), "▌");
    assert_eq!(edge.fg, crate::testing::rgb(crate::chrome::ACTIVE));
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
    let after = draw(&app, size);
    let after_rows = rows(&after);
    let second_y = find(&after_rows, "Use file sizes only");
    let second_x = column(&after_rows[second_y], "Use file sizes only");
    assert!(after[(second_x as u16, second_y as u16)].bold);
    assert!(
        after_rows[second_y].trim_start().starts_with('▌'),
        "the focused choice carries the active bar: {}",
        after_rows[second_y]
    );
    assert!(!after_rows.join("\n").contains("▸ [ ]"));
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
        let dock = dock_rows(&draw(&app, size), &panel);
        let input = find(&dock, "Type answer…");
        let reply = find(&dock, "Reply   Reject question");
        assert!(reply > input, "{}", dock.join("\n"));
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
    let header = find(dock, "Permission · read");
    let deny = find(dock, "[n] Deny   [y] Allow once");
    assert!(header < deny, "{}", dock.join("\n"));
    assert!(
        find(dock, "notes/a") < deny,
        "the resource is visible above the actions:\n{}",
        dock.join("\n")
    );
    assert!(!dock.join("\n").contains("[  Deny]"), "{}", dock.join("\n"));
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
        panel.lines.len() <= crate::review_dialog::MAX_ROWS,
        "guardrail must stay within MAX_ROWS (got {} rows)",
        panel.lines.len()
    );
    let minimal = open(
        decision::Kind::Guardrail,
        json!({"id":"grq_short","action":"shell","reason":"Outside workspace","resources":["echo hi"]}),
        size,
    );
    assert!(
        crate::review_dialog::layout(&minimal, size)
            .dialog
            .panel
            .lines
            .len()
            < crate::review_dialog::MAX_ROWS,
        "short guardrail should size to content without blank filler rows"
    );
    let buffer = draw(&app, size);
    let rendered = rows(&buffer);
    let dock = &rendered[panel.y..panel.y + panel.lines.len()];
    let text = dock.join("\n");

    let top_rule_y = panel.y;
    assert!(!text.contains('╭'), "a borderless sheet: {text}");
    let corner = (panel.x + crate::dock::INSET) as u16;
    assert_eq!(buffer[(corner, top_rule_y as u16)].symbol(), "─", "{text}");
    assert_eq!(
        buffer[(corner, top_rule_y as u16)].fg,
        crate::testing::rgb(crate::chrome::ERROR),
        "a stored hard-review flag renders with the ordinary gate accent"
    );
    assert!(!text.contains("Hard guardrail"), "{text}");
    assert!(
        text.contains("Guardrail · standard.review.home-child"),
        "{text}"
    );
    for action in ["Deny", "Allow once", "Allow for this Session"] {
        assert!(text.contains(action), "missing {action}:\n{text}");
    }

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
        2,
        "rule ID appears once in header and once in Rule row:\n{text}"
    );
    assert!(
        text.contains("Escalated for approval"),
        "project escalation must be rendered:\n{text}"
    );

    let reason_y = panel.y + find(dock, "Deletes a direct child of the home directory");
    let command_y = panel.y + find(dock, "rm -rf ~/build-cache && echo done");
    let reason_label_x = column(&rendered[reason_y], "Reason");
    let reason_val_x = column(&rendered[reason_y], "Deletes a direct child");
    let command_val_x = column(&rendered[command_y], "rm -rf ~/build-cache");
    assert_eq!(reason_label_x, panel.x + crate::dock::INSET);
    assert_eq!(reason_val_x, reason_label_x + 11);
    assert_eq!(
        reason_val_x, command_val_x,
        "2-column detail values should align vertically:\n{text}"
    );
    assert_eq!(
        buffer[(reason_label_x as u16, reason_y as u16)].fg,
        crate::testing::rgb(crate::dialog::SUBDUED),
        "detail label must use subdued ink"
    );
    assert_eq!(
        buffer[(command_val_x as u16, command_y as u16)].bg,
        crate::testing::rgb(crate::chrome::BAND),
        "shell command should sit on the surface-overlay well"
    );
    assert!(!text.contains("Guardrail · allow or deny"), "{text}");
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
    assert!(rendered.contains("Form · field 1 of 4"), "{rendered}");
    assert!(rendered.contains("Replica count"), "{rendered}");
    assert!(rendered.contains("Type whole number…"), "{rendered}");
    assert!(rendered.contains("min 1"), "{rendered}");
    assert!(rendered.contains("Recommended safe default"), "{rendered}");

    app.edit(Key::Paste("4".into()), size);
    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Form · field 2 of 4"), "{rendered}");
    assert!(rendered.contains("Canary ratio"), "{rendered}");
    assert!(rendered.contains("Type number…"), "{rendered}");

    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Form · field 3 of 4"), "{rendered}");
    assert!(rendered.contains("92%"), "{rendered}");
    assert!(rendered.contains("Passing build"), "{rendered}");

    app.edit(Key::Ctrl('n'), size);
    let rendered = rows(&draw(&app, size)).join("\n");
    assert!(rendered.contains("Form · field 4 of 4"), "{rendered}");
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
    assert!(rendered.contains("Question · choose one"), "{rendered}");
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
    let uncertain_x = column(&rendered[uncertain_y], "The backend");
    assert_eq!(
        buffer[(uncertain_x as u16, uncertain_y as u16)].fg,
        crate::testing::rgb(crate::chrome::WARNING)
    );
    let tool_y = find(&rendered, "shell");
    let tool_x = column(&rendered[tool_y], "shell");
    assert_eq!(
        buffer[(tool_x as u16, tool_y as u16)].fg,
        crate::testing::rgb(crate::dialog::SUBDUED)
    );
}

#[test]
fn settled_and_uncertain_requests_stay_read_only_and_reload_never_restores_actions() {
    let size = (110, 34);
    let request = json!({
        "id": "grq_settle",
        "action": "shell",
        "reason": "Outside repository",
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
fn uncertain_recovery_decision_returns_only_after_a_fresh_read_confirms_it_is_open() {
    let size = (120, 36);
    let item = json!({"kind": "recovery", "itemID": "rvw_unc", "reason": "restart",
        "payload": {"type": "recovery", "tools": [{"name": "shell"}]}});
    let mut app = open(decision::Kind::Review, item, size);
    let request = app.decisions[0].clone();
    let identity = Identity::Decision(request.identity.clone());
    app.uncertain.insert(identity.clone());
    let locked = rows(&draw(&app, size)).join("\n");
    assert!(locked.contains("Read-only · outcome uncertain"), "{locked}");
    assert!(matches!(app.edit(Key::Tab, size), Action::None));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));

    app.establish_decisions(decision::Kind::Review, vec![request]);
    let reopened = rows(&draw(&app, size)).join("\n");
    assert!(!reopened.contains("outcome uncertain"), "{reopened}");
    assert!(
        reopened.contains("The request is still open. Choose again to send your choice."),
        "{reopened}"
    );
    app.edit(Key::Tab, size);
    let Action::Control(sent, _, _) = app.edit(Key::Enter, size) else {
        panic!("a confirmed open request accepts one explicit decision");
    };
    assert_eq!(sent, identity);

    app.uncertain.insert(identity.clone());
    app.establish_decisions(decision::Kind::Review, Vec::new());
    assert!(!app.uncertain.contains(&identity));
    let settled = rows(&draw(&app, size)).join("\n");
    assert!(!settled.contains("outcome uncertain"), "{settled}");
}

#[test]
fn decision_block_visual_matrix_captures_standard_narrow_and_restored_states() {
    let capture = |app: &App, size: (usize, usize)| -> String {
        let panel = crate::review_dialog::layout(app, size).dialog.panel;
        dock_rows(&draw(app, size), &panel).join("\n")
    };

    let mut guard = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_matrix",
            "action": "shell",
            "reason": "Deletes a direct child of the home directory",
            "resources": ["rm -rf ~/build-cache && echo done", "rm -rf ~/build-cache && echo done"],
            "directories": ["/Users/owner/build-cache"],
            "ruleIDs": ["standard.review.home-child"]
        }),
        (120, 36),
    );
    let unfocused = capture(&guard, (120, 36));
    assert!(
        unfocused.contains("[n] Deny   [y] Allow once   [a] Allow for this Session   Show again")
    );
    guard.edit(Key::Tab, (120, 36));
    guard.edit(Key::Tab, (120, 36));
    let focused_buf = draw(&guard, (120, 36));
    let focused = capture(&guard, (120, 36));
    assert!(
        focused.contains("[n] Deny   [y] Allow once   [a] Allow for this Session   Show again")
    );
    let allow_y = find(&rows(&focused_buf), "[n] Deny   [y] Allow once");
    let allow_x = column(&rows(&focused_buf)[allow_y], "Allow once");
    assert_eq!(
        focused_buf[(allow_x as u16, allow_y as u16)].fg,
        crate::testing::rgb(crate::chrome::ACTIVE)
    );
    assert_eq!(
        focused_buf[(allow_x as u16, allow_y as u16)].bg,
        crate::testing::rgb(crate::dialog::PANEL)
    );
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
    assert!(perm_view.contains("[n] Deny   [y] Allow once   [a] Allow for this Session"));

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
    assert!(ques_view.trim_start().starts_with('─'), "{ques_view}");
    assert!(!ques_view.contains('╭'), "{ques_view}");
    assert!(ques_view.contains("Question · choose one"), "{ques_view}");
    assert!(ques_view.contains("internal-preview"));
    assert!(ques_view.contains("Reply   Reject question"));

    let mut narrow = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_narrow",
            "action": "shell",
            "reason": "Runs outside workspace",
            "resources": ["rsync -av ./dist /srv/release/v1 && chmod -R 755 /srv/release/v1 && echo ok"],
            "directories": ["/srv/release/v1"],
            "ruleIDs": ["standard.review.outside-repo"]
        }),
        (38, 14),
    );
    narrow.edit(Key::Tab, (38, 14));
    narrow.edit(Key::PageDown, (38, 14));
    let narrow_view = capture(&narrow, (38, 14));
    assert!(narrow_view.contains("Deny"));
    assert!(narrow_view.contains("Enter confirm"));

    let short_form = open(decision::Kind::Form, long_form(), (160, 16));
    let short_view = capture(&short_form, (160, 16));
    assert!(short_view.contains("Reply   Cancel request"));
    assert!(short_view.contains("Enter confirm"));
}

#[test]
fn decision_block_parity_hints_placeholders_and_monochrome() {
    let size = (120, 36);
    let mut guard = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_parity",
            "action": "shell",
            "reason": "Runs outside workspace",
            "resources": ["echo sample"]
        }),
        size,
    );
    guard.edit(Key::Tab, size);
    let screen = rows(&draw(&guard, size));
    let hint_y = find(&screen, "Enter confirm");
    assert!(
        screen[hint_y].find("Enter confirm").unwrap() < screen[hint_y].find("Tab action").unwrap(),
        "Enter confirm must lead Tab action:\n{}",
        screen[hint_y]
    );

    let mono_buf = &crate::testing::monochrome(&view::frame(&guard, size));
    let mono_rows = rows(mono_buf);
    let deny_y = find(&mono_rows, "[n] Deny   [y] Allow once");
    let deny_x = column(&mono_rows[deny_y], "Deny");
    assert!(
        mono_buf[(deny_x as u16, deny_y as u16)].bold,
        "focused button must stay bold in monochrome mode"
    );

    for (kind, item, expected) in [
        (
            decision::Kind::Question,
            question(json!({"question": "What should change?"})),
            "Type answer…",
        ),
        (
            decision::Kind::Form,
            json!({"id": "frm_num", "title": "Scale", "fields": [{"key": "n", "title": "Count", "type": "integer"}]}),
            "Type whole number…",
        ),
        (
            decision::Kind::Form,
            json!({"id": "frm_flt", "title": "Ratio", "fields": [{"key": "r", "title": "Ratio", "type": "number"}]}),
            "Type number…",
        ),
        (
            decision::Kind::ChildQuestion,
            json!({"sessionID": "ses_child", "parentID": "ses_design", "question": {"id": "q_child", "text": "Which target?"}}),
            "Type answer…",
        ),
    ] {
        let mut app = open(kind, item, size);
        let empty = rows(&draw(&app, size)).join("\n");
        assert!(
            empty.contains(expected),
            "{kind:?} missing {expected}:\n{empty}"
        );
        app.edit(Key::Paste("42".into()), size);
        let filled = rows(&draw(&app, size)).join("\n");
        assert!(
            filled.contains("42") && !filled.contains(expected),
            "{filled}"
        );
    }

    let ext = open(
        decision::Kind::Form,
        json!({"id": "frm_ext", "title": "Auth", "fields": [{"key": "auth", "title": "Authorize", "type": "external", "url": "https://example.test/auth"}]}),
        size,
    );
    let ext_screen = rows(&draw(&ext, size)).join("\n");
    assert!(ext_screen.contains("^O open"), "{ext_screen}");

    let mut list_app = session();
    list_app.establish_decisions(
        decision::Kind::Guardrail,
        vec![
            decision::Pending::parse(
                decision::Kind::Guardrail,
                "ses_design",
                &json!({"id": "grq_1", "sessionID": "ses_design", "action": "shell", "reason": "Outside workspace", "resources": ["echo preview-cmd"]}),
            )
            .unwrap(),
        ],
    );
    list_app.modal = Modal::Decisions(0);
    let list_screen = rows(&draw(&list_app, (100, 28))).join("\n");
    assert!(list_screen.contains("Notifications inbox"), "{list_screen}");
    assert!(list_screen.contains("Guardrail review"), "{list_screen}");
    assert!(list_screen.contains("echo preview-cmd"), "{list_screen}");
}

#[test]
fn decision_gallery_capture() {
    fn rgb_hex(color: Color, default: &str) -> String {
        match color {
            Color::Rgb { r, g, b } => format!("#{r:02X}{g:02X}{b:02X}"),
            _ => default.to_owned(),
        }
    }

    fn render_buf(
        app: &App,
        size: (usize, usize),
        monochrome: bool,
    ) -> (Buffer, Option<(u16, u16)>) {
        let frame = view::frame(app, size);
        let cursor = frame.cursor;
        let buffer = if monochrome {
            crate::testing::monochrome(&frame)
        } else {
            crate::testing::grid(&frame)
        };
        (buffer, cursor)
    }

    fn serialize_buf(
        buffer: &Buffer,
        crop: (usize, usize, usize, usize),
        cursor: Option<(u16, u16)>,
        monochrome: bool,
    ) -> Value {
        let (cx, cy, cw, ch) = crop;
        let mut lines = Vec::new();
        for y in cy..(cy + ch).min(buffer.height) {
            let mut spans: Vec<Value> = Vec::new();
            let mut cur_text = String::new();
            let mut cur_style: Option<(String, String, bool)> = None;
            let mut x = cx;
            while x < cx + cw {
                let cell = &buffer[(x as u16, y as u16)];
                let sym = cell.symbol();
                x += terminal::cell_width(sym).max(1);
                let fg = if monochrome {
                    "#E0E2ED".to_owned()
                } else {
                    rgb_hex(cell.fg, "#E0E2ED")
                };
                let bg = if monochrome {
                    "#10131B".to_owned()
                } else {
                    rgb_hex(cell.bg, "#10131B")
                };
                let bold = cell.bold;
                let style_key = (fg, bg, bold);
                if cur_style.as_ref() == Some(&style_key) {
                    cur_text.push_str(sym);
                } else {
                    if let Some((fg, bg, bold)) = cur_style.take() {
                        spans.push(json!({"t": cur_text, "fg": fg, "bg": bg, "b": bold}));
                        cur_text.clear();
                    }
                    cur_text.push_str(sym);
                    cur_style = Some(style_key);
                }
            }
            if let Some((fg, bg, bold)) = cur_style {
                spans.push(json!({"t": cur_text, "fg": fg, "bg": bg, "b": bold}));
            }
            lines.push(Value::Array(spans));
        }
        let rel_cursor = cursor.and_then(|(x, y)| {
            let (x, y) = (usize::from(x), usize::from(y));
            (x >= cx && x < cx + cw && y >= cy && y < cy + ch).then(|| json!([x - cx, y - cy]))
        });
        json!({"w": cw, "h": ch, "lines": lines, "cursor": rel_cursor})
    }

    let mut records: Vec<Value> = Vec::new();
    let mut record = |id: &str,
                      group: &str,
                      title: &str,
                      stage: &str,
                      source: &str,
                      tests: &str,
                      tokens: &str,
                      notes: &str,
                      app: &App,
                      size: (usize, usize),
                      crop: Option<(usize, usize, usize, usize)>,
                      monochrome: bool,
                      must_contain: &[&str]| {
        let (buf, cursor) = render_buf(app, size, monochrome);
        let crop = crop.unwrap_or((0, 0, size.0, size.1));
        let visible = region(&buf, crop).join("\n");
        for needle in must_contain {
            assert!(
                visible.contains(needle),
                "gallery scene {id} ({title} / {stage}) cropped view missing {needle:?}:\n{visible}"
            );
        }
        records.push(json!({
            "id": id,
            "group": group,
            "title": title,
            "stage": stage,
            "size": [size.0, size.1],
            "source": source,
            "tests": tests,
            "tokens": tokens,
            "notes": notes,
            "monochrome": monochrome,
            "frame": serialize_buf(&buf, crop, cursor, monochrome),
        }));
    };

    let dock_crop = |app: &App, size: (usize, usize)| {
        let p = crate::review_dialog::layout(app, size).dialog.panel;
        (p.x, p.y, p.width, p.lines.len())
    };
    let modal_crop = |app: &App, size: (usize, usize)| {
        view::legacy_dialog_geometry(app, size).unwrap_or((0, 0, size.0, size.1))
    };
    let composer_crop = |app: &App, size: (usize, usize), heading: &str| {
        let (buf, _) = render_buf(app, size, false);
        let pane = crate::atelier::page_geometry(size);
        let top = find(&region(&buf, pane), heading).saturating_sub(1);
        (pane.0, pane.1 + top, pane.2, pane.3 - top)
    };

    let mut a1 = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_gallery_shell",
            "action": "shell",
            "reason": "Deletes a direct child of the home directory",
            "resources": [
                "rm -rf ~/synthetic-cache && echo cleaned",
                "rm -rf ~/synthetic-cache && echo cleaned"
            ],
            "directories": ["/Users/sample/synthetic-cache"],
            "ruleIDs": ["standard.review.home-child"]
        }),
        (120, 36),
    );
    let c = dock_crop(&a1, (120, 36));
    record(
        "A1.1",
        "A",
        "Guardrail (Shell)",
        "Opened / default (unfocused)",
        "review_dialog.rs, decision.rs",
        "decision_dock_design_tests",
        "surface-offset, surface-overlay, warning, border, text, text-subdued",
        "Compact 11-row natural height, deduplicated shell command in BAND well, no auto-selected action.",
        &a1,
        (120, 36),
        Some(c),
        false,
        &[
            "Guardrail · standard.review.home-child",
            "LIVE REQUEST",
            "[n] Deny   [y] Allow once",
            "Enter confirm",
        ],
    );
    a1.edit(Key::Tab, (120, 36));
    a1.edit(Key::Tab, (120, 36));
    record(
        "A1.2",
        "A",
        "Guardrail (Shell)",
        "Focused action (Allow once)",
        "review_dialog.rs, decision.rs",
        "decision_dock_design_tests",
        "primary, on-primary, surface-overlay, warning",
        "Tab puts Allow once in bold active ink on the sheet. Enter confirms.",
        &a1,
        (120, 36),
        Some(c),
        false,
        &["Allow once", "Enter confirm"],
    );
    record(
        "A1.6",
        "A",
        "Guardrail (Shell)",
        "Monochrome (NO_COLOR) focused",
        "review_dialog.rs, terminal.rs",
        "decision_block_parity_hints_placeholders_and_monochrome",
        "NO_COLOR bold + words",
        "Strips RGB while retaining bold focus and explicit state text.",
        &a1,
        (120, 36),
        Some(c),
        true,
        &["Allow once", "Guardrail · standard.review.home-child"],
    );
    a1.decisions.clear();
    let c = dock_crop(&a1, (120, 36));
    record(
        "A1.5",
        "A",
        "Guardrail (Shell)",
        "Settled / Read-only",
        "review_dialog.rs, session.rs",
        "settled_and_uncertain_requests_stay_read_only_and_reload_never_restores_actions",
        "border, text-subdued",
        "Badge switches to SETTLED, buttons & Enter confirm removed, Tab/Enter cannot submit.",
        &a1,
        (120, 36),
        Some(c),
        false,
        &["SETTLED", "Read-only · request settled", "Esc back"],
    );

    let mut a1_long = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_gallery_long",
            "action": "shell",
            "reason": "Long multi-step shell script outside workspace",
            "resources": ["step-1 --dry-run\nstep-2 --verify /srv/sample/a\nstep-3 --verify /srv/sample/b\nstep-4 --verify /srv/sample/c\nstep-5 --verify /srv/sample/d\nstep-6 --verify /srv/sample/e\nstep-7 --finalize-tail"],
            "directories": ["/srv/sample"],
            "ruleIDs": ["standard.review.outside-repo"]
        }),
        (120, 36),
    );
    a1_long.edit(Key::BackTab, (120, 36));
    a1_long.edit(Key::PageDown, (120, 36));
    let c = dock_crop(&a1_long, (120, 36));
    record(
        "A1.3",
        "A",
        "Guardrail (Shell)",
        "Scrolled detail (pinned controls)",
        "review_dialog.rs, session.rs",
        "review_dialog_tests::decision_dock_pages_details_without_moving_controls",
        "border, surface-overlay, primary",
        "PageDown reveals tail lines and updates divider scroll range while focused button stays pinned.",
        &a1_long,
        (120, 36),
        Some(c),
        false,
        &[
            "step-7 --finalize-tail",
            "Cancel request",
            "PgUp/PgDn scroll",
        ],
    );

    let mut a1_narrow = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_gallery_narrow",
            "action": "shell",
            "reason": "Runs outside workspace",
            "resources": ["rsync --dry-run ./dist /srv/sample/v1"],
            "directories": ["/srv/sample/v1"],
            "ruleIDs": ["standard.review.outside-repo"]
        }),
        (38, 14),
    );
    a1_narrow.edit(Key::Tab, (38, 14));
    let c = dock_crop(&a1_narrow, (38, 14));
    record(
        "A1.4",
        "A",
        "Guardrail (Ordinary, Shell)",
        "Narrow & short (38×14)",
        "review_dialog.rs, view.rs",
        "decision_block_visual_matrix_captures_standard_narrow_and_restored_states",
        "warning, destructive, on-destructive",
        "The clipped header continues in the body. The rule, selected action and Enter confirm stay visible.",
        &a1_narrow,
        (38, 14),
        Some(c),
        false,
        &["standard.review.outside-repo", "Deny", "Enter confirm"],
    );

    let mut a2 = open(
        decision::Kind::Guardrail,
        json!({
            "id": "grq_gallery_ord",
            "action": "shell",
            "reason": "Modifies files outside the repository",
            "resources": ["cp -n ./notes.md /srv/sample/notes.md"],
            "directories": ["/srv/sample"],
            "ruleIDs": ["standard.review.outside-repo"],
            "coordinationEscalation": {"reasons": [{"sessionID": "ses_master", "reason": "Requires owner sign-off"}]}
        }),
        (120, 36),
    );
    let c = dock_crop(&a2, (120, 36));
    record(
        "A2.1",
        "A",
        "Guardrail (Ordinary + Escalation)",
        "Live 5-action ordinary review",
        "review_dialog.rs, decision.rs",
        "short_guardrail_uses_compact_height_aligned_layout_and_deduplicates_shell_details",
        "warning, surface-overlay, text-subdued",
        "Warning accent, Escalation chain, includes Allow for this Session.",
        &a2,
        (120, 36),
        Some(c),
        false,
        &["Escalation", "Allow for this Session"],
    );
    let busy_id = Identity::Decision(a2.decisions[0].identity.clone());
    a2.busy = Some(Mutation::Control(busy_id, "Decision"));
    let c = dock_crop(&a2, (120, 36));
    record(
        "A2.3",
        "A",
        "Guardrail (Ordinary)",
        "Submitting in-flight",
        "review_dialog.rs, session.rs",
        "review_dialog_tests::submission_feedback_is_bound_to_the_open_request",
        "warning, surface-overlay, border",
        "SUBMITTING badge, interactive buttons locked out to prevent duplicate submission.",
        &a2,
        (120, 36),
        Some(c),
        false,
        &["SUBMITTING", "Submitting decision"],
    );

    let a2_rev = open(
        decision::Kind::Review,
        json!({
            "kind": "guardrail",
            "itemID": "rvw_gallery_1",
            "sessionTitle": "Build worker",
            "reason": "defer_entry",
            "payload": {
                "type": "guardrail",
                "action": "shell",
                "reason": "Outside repository target",
                "resources": ["mkdir -p /srv/sample/out"],
                "directories": ["/srv/sample"]
            }
        }),
        (120, 36),
    );
    let c = dock_crop(&a2_rev, (120, 36));
    record(
        "A2.2",
        "A",
        "Guardrail (Review Box)",
        "Deferred item opened from Review tab",
        "review_dialog.rs, decision.rs",
        "review_dialog_tests::live_and_deferred_requests_render_their_typed_choices_and_preserve_scope",
        "warning, surface-overlay, border",
        "REVIEW BOX badge, scoped to 3 session.review.decide actions, preserves Deferred provenance.",
        &a2_rev,
        (120, 36),
        Some(c),
        false,
        &["REVIEW BOX", "Allow for this Session", "Build worker"],
    );

    let mut a3 = open(
        decision::Kind::Permission,
        json!({
            "id": "per_gallery",
            "action": "edit",
            "reason": "Modifies configuration outside workspace",
            "resources": ["~/.config/ycoding/cli.json"],
            "save": ["~/.config/ycoding/*"]
        }),
        (120, 36),
    );
    a3.edit(Key::Tab, (120, 36));
    let c = dock_crop(&a3, (120, 36));
    record(
        "A3.1",
        "A",
        "Permission (Saveable)",
        "Focused destructive Deny",
        "review_dialog.rs, decision.rs",
        "live_permission_dock_separates_context_actions_and_shortcuts",
        "warning, destructive, on-destructive, border",
        "Deny uses bold destructive ink on the sheet. The Always scope stays visible.",
        &a3,
        (120, 36),
        Some(c),
        false,
        &[
            "Permission · edit",
            "[n] Deny   [y] Allow once",
            "~/.config/ycoding/*",
        ],
    );
    let unc_id = Identity::Decision(a3.decisions[0].identity.clone());
    a3.uncertain.insert(unc_id);
    let c = dock_crop(&a3, (120, 36));
    record(
        "A3.3",
        "A",
        "Permission (Saveable)",
        "Uncertain read-only",
        "review_dialog.rs, session.rs",
        "settled_and_uncertain_requests_stay_read_only_and_reload_never_restores_actions",
        "error, surface-overlay, border",
        "UNCERTAIN badge in error ink, buttons omitted, request will not repeat.",
        &a3,
        (120, 36),
        Some(c),
        false,
        &["UNCERTAIN", "Read-only · outcome uncertain"],
    );
    a3.uncertain.clear();
    a3.online = false;
    let c = dock_crop(&a3, (120, 36));
    record(
        "A3.4",
        "A",
        "Permission (Saveable)",
        "Syncing / offline wait",
        "review_dialog.rs, session.rs",
        "review_dialog_tests::submission_feedback_is_bound_to_the_open_request",
        "warning, surface-overlay",
        "SYNCING badge and warning feedback until fresh state returns.",
        &a3,
        (120, 36),
        Some(c),
        false,
        &["SYNCING", "Waiting for current request state"],
    );

    let mut a3_narrow = open(
        decision::Kind::Permission,
        json!({"id": "per_narrow_g", "action": "read", "resources": ["scope/first", "scope/last"], "save": ["scope/*"]}),
        (24, 16),
    );
    for _ in 0..3 {
        a3_narrow.edit(Key::Tab, (24, 16));
    }
    let c = dock_crop(&a3_narrow, (24, 16));
    record(
        "A3.2",
        "A",
        "Permission (Saveable)",
        "Narrow 24×16 wrapped button",
        "review_dialog.rs, view.rs",
        "narrow_decisions_preserve_wrapped_details_and_action_scope",
        "primary, on-primary, surface-offset",
        "One-cell gutters leave room for both lines of the selected permission label.",
        &a3_narrow,
        (24, 16),
        Some(c),
        false,
        &["Allow for this", "Session", "Enter confirm"],
    );

    let mut a4 = open(
        decision::Kind::Question,
        question(json!({
            "header": "Release channel",
            "question": "Which channel should publish the verified archive?",
            "options": choices(&["Stable", "Canary"])
        })),
        (120, 36),
    );
    a4.edit(Key::Down, (120, 36));
    a4.edit(Key::Down, (120, 36));
    let c = dock_crop(&a4, (120, 36));
    record(
        "A4.1",
        "A",
        "Question (Single Choice + Other)",
        "Empty custom placeholder",
        "review_dialog.rs, decision.rs",
        "decision_block_parity_hints_placeholders_and_monochrome",
        "info, primary, surface-overlay, text-subdued",
        "Header + prompt, subdued Type answer… placeholder inside BAND editor with caret.",
        &a4,
        (120, 36),
        Some(c),
        false,
        &["Release channel", "Type answer…"],
    );
    a4.edit(Key::Paste("internal-preview".into()), (120, 36));
    let c = dock_crop(&a4, (120, 36));
    record(
        "A4.2",
        "A",
        "Question (Single Choice + Other)",
        "Typing custom answer",
        "review_dialog.rs, decision.rs",
        "open_question_and_free_form_render_plain_text_fields",
        "info, primary, surface-overlay, text",
        "Plain text input without prompt glyph.",
        &a4,
        (120, 36),
        Some(c),
        false,
        &["internal-preview"],
    );

    let mut a4_light = open(
        decision::Kind::Question,
        question(json!({"question": "Which path?", "options": choices(&["Notes", "Docs"])})),
        (100, 28),
    );
    a4_light.system_light = true;
    a4_light.edit(Key::Tab, (100, 28));
    let c = dock_crop(&a4_light, (100, 28));
    record(
        "A4.3",
        "A",
        "Question (Light Theme)",
        "Default daylight theme contrast",
        "review_dialog.rs, theme.rs",
        "selected_reply_uses_readable_ink_in_the_default_light_theme",
        "theme::apply_light, readable_ink (T1)",
        "The selected Reply label uses bold active ink on the white sheet.",
        &a4_light,
        (100, 28),
        Some(c),
        false,
        &["Reply", "Enter confirm"],
    );

    let mut a4_tiny = open(
        decision::Kind::Question,
        question(json!({"question": "Which path?", "options": [{"label": "Notes"}]})),
        (20, 7),
    );
    a4_tiny.edit(Key::Tab, (20, 7));
    record(
        "A4.4",
        "A",
        "Question (Ultra-compact)",
        "Centered 20×7 fallback",
        "review_dialog.rs, dialog.rs",
        "compact_question_keeps_explicit_confirmation_visible",
        "info, primary, on-primary",
        "Switches to centered panel below 14 rows while keeping focused action and Enter confirm.",
        &a4_tiny,
        (20, 7),
        None,
        false,
        &["Reply", "Enter confirm"],
    );

    let mut a5 = open(
        decision::Kind::Form,
        json!({
            "id": "frm_gallery",
            "title": "Deployment gate",
            "assessment": {
                "mode": "auto",
                "sourceSessionID": "ses_judge",
                "fields": [
                    {"key": "replicas", "status": "assessed", "reason": "Recommended safe default", "grades": []},
                    {"key": "targets", "status": "assessed", "reason": "CLI verified", "grades": [
                        {"choice": "cli", "confidence": 0.92, "evidence": "Passing build"}
                    ]}
                ]
            },
            "fields": [
                {"key": "replicas", "title": "Replica count", "type": "integer", "required": true, "minimum": 1, "maximum": 8},
                {"key": "targets", "title": "Targets", "type": "multiselect", "custom": true, "options": [
                    {"value": "cli", "label": "CLI", "description": "Native binary"},
                    {"value": "web", "label": "Web"}
                ]},
                {"key": "oauth", "title": "Authorize external", "type": "external", "url": "https://example.test/authorize"}
            ]
        }),
        (120, 36),
    );
    a5.edit(Key::Tab, (120, 36));
    a5.edit(Key::Enter, (120, 36));
    let c = dock_crop(&a5, (120, 36));
    record(
        "A5.1",
        "A",
        "Form (Integer + Assessment)",
        "Constraints, assessment & validation error",
        "review_dialog.rs, decision.rs",
        "typed_form_and_question_variants_render_headers_constraints_external_and_assessments",
        "info, warning, error, surface-overlay",
        "Whole number placeholder, min/max constraints, warning assessment, inline required error.",
        &a5,
        (120, 36),
        Some(c),
        false,
        &[
            "Form · field 1 of 3",
            "min 1 · max 8",
            "Replica count is required",
            "Type whole number…",
        ],
    );
    a5.edit(Key::Ctrl('n'), (120, 36));
    a5.edit(Key::Char(' '), (120, 36));
    let c = dock_crop(&a5, (120, 36));
    record(
        "A5.2",
        "A",
        "Form (Multiselect + Grades)",
        "Checked choice with confidence & evidence",
        "review_dialog.rs, decision.rs",
        "typed_form_and_question_variants_render_headers_constraints_external_and_assessments",
        "info, primary, warning, text-subdued",
        "Per-option 92% · Passing build grade beside CLI option.",
        &a5,
        (120, 36),
        Some(c),
        false,
        &["Form · field 2 of 3", "CLI", "92%"],
    );
    a5.edit(Key::Ctrl('n'), (120, 36));
    let c = dock_crop(&a5, (120, 36));
    record(
        "A5.3",
        "A",
        "Form (External Action)",
        "External URL + ^O open + ack checkbox",
        "review_dialog.rs, decision.rs",
        "typed_form_and_question_variants_render_headers_constraints_external_and_assessments",
        "info, primary, text-subdued",
        "External URL in info ink, ^O open shortcut, explicit acknowledgement option.",
        &a5,
        (120, 36),
        Some(c),
        false,
        &[
            "Form · field 3 of 3",
            "https://example.test/authorize",
            "^O open",
        ],
    );

    let a5_short = open(decision::Kind::Form, long_form(), (160, 16));
    let c = dock_crop(&a5_short, (160, 16));
    record(
        "A5.4",
        "A",
        "Form (Long Description)",
        "Short wide 160×16 cap",
        "review_dialog.rs, view.rs",
        "ask_dock_shares_the_subagents_dock_frame_and_keeps_the_transcript_visible",
        "info, primary, surface-overlay",
        "7-row short-terminal cap keeps choices, buttons, and Enter confirm visible.",
        &a5_short,
        (160, 16),
        Some(c),
        false,
        &["Questions", "Reply   Cancel request", "Enter confirm"],
    );

    let mut a6_child = open(
        decision::Kind::ChildQuestion,
        json!({"sessionID": "ses_worker", "parentID": "ses_design", "question": {"id": "q_child", "text": "Should I run the offline fixture suite before staging?"}}),
        (120, 36),
    );
    a6_child.edit(
        Key::Paste("Yes, run offline checks first.".into()),
        (120, 36),
    );
    let c = dock_crop(&a6_child, (120, 36));
    record(
        "A6.1",
        "A",
        "Subagent / Child Question",
        "Typed plain-text answer",
        "review_dialog.rs, decision.rs",
        "review_dialog_tests::live_and_deferred_requests_render_their_typed_choices_and_preserve_scope",
        "info, surface-overlay, text-subdued",
        "Single Reply action, plain multiline BAND editor.",
        &a6_child,
        (120, 36),
        Some(c),
        false,
        &[
            "Subagent question · free text",
            "Yes, run offline checks first.",
            "Reply",
        ],
    );

    let mut a6_rec = open(
        decision::Kind::Review,
        json!({"kind": "recovery", "itemID": "rvw_rec", "reason": "restart", "payload": {"type": "recovery", "tools": [{"name": "shell"}, {"name": "edit"}]}}),
        (120, 36),
    );
    a6_rec.edit(Key::BackTab, (120, 36));
    let c = dock_crop(&a6_rec, (120, 36));
    record(
        "A6.2",
        "A",
        "Restart Recovery (Review Box)",
        "Warning uncertainty & destructive Stop focus",
        "review_dialog.rs, decision.rs",
        "recovery_editor_uses_warning_uncertainty_and_subdued_tools",
        "warning, text-subdued, destructive, on-destructive",
        "Uncertainty copy in warning ink, interrupted tools subdued, Stop highlighted destructive.",
        &a6_rec,
        (120, 36),
        Some(c),
        false,
        &["Restart recovery", "could not confirm", "Continue   Stop"],
    );

    let mut b1 = session();
    b1.establish_decisions(
        decision::Kind::Guardrail,
        vec![
            decision::Pending::parse(decision::Kind::Guardrail, "ses_design", &json!({"id": "grq_b1", "sessionID": "ses_design", "action": "shell", "reason": "Outside workspace", "resources": ["echo preview-target"]})).unwrap(),
        ],
    );
    b1.establish_decisions(
        decision::Kind::Question,
        vec![
            decision::Pending::parse(decision::Kind::Question, "ses_design", &json!({"id": "qst_b1", "sessionID": "ses_design", "questions": [{"header": "Target branch", "question": "Pick target?"}]})).unwrap(),
        ],
    );
    b1.modal = Modal::Decisions(0);
    let c = modal_crop(&b1, (100, 28));
    record(
        "B1.1",
        "B",
        "Pending Decisions List (Sibling)",
        "Populated with operation/prompt previews",
        "view.rs, dialog.rs::compact_panel",
        "decision_block_parity_hints_placeholders_and_monochrome",
        "surface-offset, primary, on-primary, text-subdued",
        "Reuses compact_panel with aligned subdued preview next to each request title.",
        &b1,
        (100, 28),
        Some(c),
        false,
        &[
            "Notifications inbox",
            "echo preview-target",
            "Target branch",
        ],
    );
    b1.decisions.clear();
    b1.settle_location_forms(Ok(Vec::new()));
    b1.alerts = Default::default();
    let c = modal_crop(&b1, (100, 28));
    record(
        "B1.2",
        "B",
        "Pending Decisions List (Sibling)",
        "Empty state",
        "view.rs, dialog.rs::compact_panel",
        "view::tests",
        "surface-offset, text-subdued",
        "Subdued empty state row inside compact_panel.",
        &b1,
        (100, 28),
        Some(c),
        false,
        &["No pending requests"],
    );
    b1.fresh = false;
    let c = modal_crop(&b1, (100, 28));
    record(
        "B1.3",
        "B",
        "Pending Decisions List (Sibling)",
        "Syncing state",
        "view.rs, dialog.rs::compact_panel",
        "view::tests",
        "surface-offset, text-subdued",
        "Waiting message while pending decision lists synchronize.",
        &b1,
        (100, 28),
        Some(c),
        false,
        &["Waiting for current request state"],
    );

    let mut b2 = session();
    b2.establish_decisions(
        decision::Kind::Review,
        vec![
            decision::Pending::parse(decision::Kind::Review, "ses_design", &json!({"itemID": "rvw_1", "sessionID": "ses_child_1", "rootSessionID": "ses_design", "sessionTitle": "Build worker", "kind": "guardrail", "reason": "defer_entry", "payload": {"type": "guardrail", "action": "shell", "resources": ["echo test"]}})).unwrap(),
            decision::Pending::parse(decision::Kind::Review, "ses_design", &json!({"itemID": "rvw_2", "sessionID": "ses_child_2", "rootSessionID": "ses_design", "sessionTitle": "Docs worker", "kind": "permission", "reason": "defer_entry", "payload": {"type": "permission", "action": "edit", "resources": ["README.md"]}})).unwrap(),
        ],
    );
    crate::composer::open_reviews(&mut b2);
    let c = composer_crop(&b2, (120, 36), "Review");
    record(
        "B2.1",
        "B",
        "Composer Review Tab (Sibling)",
        "Populated deferred list",
        "composer.rs, dock.rs",
        "composer::tests::review_rows_share_columns_and_mark_the_selection_in_the_gutter",
        "surface-offset, success, text, text-subdued",
        "Shared dock INSET=3 / RIGHT=4 gutters, Enter inspect leftmost in hint row.",
        &b2,
        (120, 36),
        Some(c),
        false,
        &["Review", "Build worker", "Enter inspect"],
    );
    b2.decisions.clear();
    let c = composer_crop(&b2, (120, 36), "No deferred reviews");
    record(
        "B2.2",
        "B",
        "Composer Review Tab (Sibling)",
        "Empty state",
        "composer.rs, dock.rs",
        "composer::tests::every_dock_tab_shares_the_subagents_layout",
        "surface-offset, text-subdued",
        "Stable dock height with No deferred reviews in first body row.",
        &b2,
        (120, 36),
        Some(c),
        false,
        &["No deferred reviews"],
    );
    b2.fresh = false;
    let c = composer_crop(&b2, (120, 36), "Refreshing reviews...");
    record(
        "B2.3",
        "B",
        "Composer Review Tab (Sibling)",
        "Refreshing state",
        "composer.rs, dock.rs",
        "composer::tests::every_dock_tab_shares_the_subagents_layout",
        "surface-offset, warning",
        "Warning ink Refreshing reviews... while synchronizing.",
        &b2,
        (120, 36),
        Some(c),
        false,
        &["Refreshing reviews..."],
    );

    let mut b3 = session();
    b3.draft.replace("Verify parity across native dialogs");
    let c = composer_crop(&b3, (120, 36), "Verify parity across native dialogs");
    record(
        "B3.1",
        "B",
        "Session Composer (Sibling)",
        "Active draft above footer",
        "view.rs, chrome.rs",
        "view::tests",
        "background, chrome, text, border",
        "Baseline Session composer layout replaced in-place by docked decision blocks.",
        &b3,
        (120, 36),
        Some(c),
        false,
        &["Verify parity across native dialogs"],
    );
    b3.composer.tab = Some(crate::composer::Tab::Subagents);
    let c = composer_crop(&b3, (120, 36), "Subagents");
    record(
        "B3.2",
        "B",
        "Composer Subagents Tab (Sibling)",
        "Shared dock frame",
        "composer.rs, dock.rs",
        "composer::tests::every_dock_tab_shares_the_subagents_layout",
        "surface-offset, text, text-subdued",
        "Same INSET=3 / RIGHT=4 dock geometry shared by Review and Decision dock.",
        &b3,
        (120, 36),
        Some(c),
        false,
        &["Subagents", "Esc close"],
    );

    let mut b4 = session();
    let (mut b4_copies, _) = crate::workspaces::Workspaces::new();
    b4_copies.apply_page(
        1,
        false,
        Ok((
            vec![
                crate::workspaces::Entry {
                    project: "prj_1".into(),
                    name: Some("ycoding".into()),
                    worktree: "/sample".into(),
                    directory: "/sample".into(),
                    strategy: None,
                    branch: None,
                    sessions: 4,
                    active: 1_763_999_900_000,
                    available: true,
                    working: Vec::new(),
                },
                crate::workspaces::Entry {
                    project: "prj_1".into(),
                    name: Some("ycoding".into()),
                    worktree: "/sample".into(),
                    directory: "/sample/worktrees/review".into(),
                    strategy: Some("worktree".into()),
                    branch: None,
                    sessions: 1,
                    active: 1_763_999_800_000,
                    available: true,
                    working: Vec::new(),
                },
            ],
            None,
        )),
        true,
    );
    let _ = b4_copies.key(&Key::Down, 120, "/sample");
    let _ = b4_copies.key(&Key::Ctrl('d'), 120, "/sample");
    let _ = b4_copies.key(&Key::Ctrl('d'), 120, "/sample");
    b4.modal = Modal::Workspaces(Box::new(b4_copies));
    crate::workspaces::settle(
        &mut b4,
        crate::workspaces::Write::DeleteCopy,
        ("prj_1", "/sample/worktrees/review"),
        Err(crate::workspaces::WriteError::Dirty(Some(vec![
            "M notes.txt +2 -1".into(),
        ]))),
    );
    let (x, y, width, height) = crate::atelier::page_geometry((120, 36));
    let b4_panel = crate::workspaces::copy_delete_confirmation(
        "/sample/worktrees/review",
        Some(vec!["M notes.txt +2 -1".into()]),
    )
    .panel((width, height))
    .0;
    let b4_panel = (
        x + b4_panel.x,
        y + b4_panel.y,
        b4_panel.width,
        b4_panel.lines.len(),
    );
    record(
        "B4.1",
        "B",
        "Confirmation Dialog (Sibling)",
        "Cancel selected (default safe focus)",
        "confirm.rs",
        "confirm::tests::confirmation_keeps_actions_and_message_scrolling_inside_the_backdrop",
        "surface-offset, primary, on-primary, backdrop",
        "Centered in the workspace pane with Cancel focused first and scrollable dirty-copy details.",
        &b4,
        (120, 36),
        Some(b4_panel),
        false,
        &["Delete working copy?", "Cancel", "notes.txt"],
    );
    if let Modal::Workspaces(state) = &mut b4.modal {
        let _ = state.key(&Key::Right, 120, "/sample");
    }
    record(
        "B4.2",
        "B",
        "Confirmation Dialog (Sibling)",
        "Confirm selected",
        "confirm.rs",
        "confirm::tests::confirmation_keeps_actions_and_message_scrolling_inside_the_backdrop",
        "surface-offset, primary, on-primary",
        "Moving selection highlights Delete across full row.",
        &b4,
        (120, 36),
        Some(b4_panel),
        false,
        &["Delete working copy?", "enter confirm"],
    );
    record(
        "B4.3",
        "B",
        "Confirmation Dialog (Sibling)",
        "Narrow & short (42×9) scrolled",
        "confirm.rs",
        "confirm::tests::confirmation_keeps_actions_and_message_scrolling_inside_the_backdrop",
        "surface-offset, primary, text-subdued",
        "Compacts padding and exposes pgup/pgdn scroll hint while keeping both actions visible.",
        &b4,
        (42, 9),
        None,
        false,
        &["Delete working copy?", "pgup/pgdn read"],
    );

    let mut b5 = session();
    b5.autonomy = json!({
        "permissions": "manual",
        "guardrails": "auto",
        "answers": "manual",
        "effective": {"permissions": "auto", "guardrails": "auto", "answers": "manual", "inherited": {"permissions": "ses_root"}},
        "defer": false
    });
    b5.autonomy_defaults =
        json!({"permissions": "manual", "guardrails": "manual", "answers": "manual"});
    b5.modal = Modal::Approval(0);
    let c = modal_crop(&b5, (120, 36));
    record(
        "B5.1",
        "B",
        "Autonomous Dialog (Sibling)",
        "Standard 120×36 with inherited detail",
        "view.rs::approval_dialog, dialog.rs::compact_panel",
        "view::tests::autonomous_panel_centers_reference_cells_and_keeps_home",
        "surface-offset, primary, on-primary, warning, text-subdued",
        "Compact panel showing Defaults, right-aligned effective modes, and warning inherited detail.",
        &b5,
        (120, 36),
        Some(c),
        false,
        &["Autonomous", "Permissions", "Inherited from ses_root"],
    );
    let c = modal_crop(&b5, (50, 18));
    record(
        "B5.2",
        "B",
        "Autonomous Dialog (Sibling)",
        "Narrow 50×18",
        "view.rs::approval_dialog, dialog.rs::compact_panel",
        "view::tests::compact_autonomous_inherited_details_have_no_option_hit",
        "surface-offset, primary, warning",
        "Clips cleanly inside narrow modal width while keeping all three category rows.",
        &b5,
        (50, 18),
        Some(c),
        false,
        &["Autonomous", "Permissions", "Guardrails"],
    );

    let mut b6 = session();
    let summary = crate::switcher::DotThreadSummary {
        thread_id: "thr_gallery".into(),
        kind: "thread".into(),
        name: Some("Release audit".into()),
        preview: Some("Inspect changes".into()),
        status: Some("active".into()),
        updated_at: Some(1_764_000_000),
    };
    let _ = crate::dot_thread::open(&mut b6, summary.clone());
    crate::dot_thread::apply(
        &mut b6,
        crate::dot_thread::Outcome::Loaded {
            thread_id: "thr_gallery".into(),
            serial: 1,
            read: Ok(crate::dot_thread::ReadPayload {
                thread: Some(summary.clone()),
                turns: Vec::new(),
            }),
            requests: Ok(vec![crate::dot_thread::PendingRequest {
                request_id: "req_cmd".into(),
                thread_id: "thr_gallery".into(),
                turn_id: None,
                kind: crate::dot_thread::RequestKind::CommandApproval {
                    reason: Some("Verify repository status".into()),
                    command: Some("git status --short".into()),
                    cwd: Some("/sample".into()),
                },
            }]),
        },
    );
    record(
        "B6.1",
        "B",
        "Dot Thread Request Dock (Sibling)",
        "CommandApproval live dock",
        "dot_thread.rs",
        "dot_thread::tests",
        "surface-offset, surface-overlay, warning, primary",
        "Sibling live request dock using LIVE REQUEST badge and Enter confirm   Tab action order.",
        &b6,
        (120, 36),
        Some((0, 17, 88, 16)),
        false,
        &["LIVE REQUEST", "git status --short", "Enter confirm"],
    );
    crate::dot_thread::apply(
        &mut b6,
        crate::dot_thread::Outcome::Requests {
            thread_id: "thr_gallery".into(),
            serial: 1,
            result: Ok(vec![crate::dot_thread::PendingRequest {
                request_id: "req_inp".into(),
                thread_id: "thr_gallery".into(),
                turn_id: None,
                kind: crate::dot_thread::RequestKind::UserInput {
                    questions: vec![crate::dot_thread::Question {
                        question_id: "q1".into(),
                        header: Some("Mode".into()),
                        question: "Select run mode".into(),
                        options: vec![crate::dot_thread::QuestionOption {
                            label: "Offline".into(),
                            description: Some("Deterministic fixtures".into()),
                        }],
                    }],
                },
            }]),
        },
    );
    record(
        "B6.2",
        "B",
        "Dot Thread Request Dock (Sibling)",
        "UserInput with Type answer… placeholder",
        "dot_thread.rs",
        "dot_thread::tests",
        "surface-offset, surface-overlay, info, text-subdued",
        "Sibling question dock showing shared Type answer… placeholder parity.",
        &b6,
        (120, 36),
        Some((0, 17, 88, 16)),
        false,
        &["Mode: Select run mode", "Type answer…"],
    );

    let mut c1 = session();
    c1.transcript.clock = Some(1_764_000_000_000);
    crate::switcher::open(&mut c1);
    crate::switcher::reload(
        &mut c1,
        vec![
            json!({"id": "ses_design", "title": "Design fixture", "time": {"updated": 1_763_999_900_000u64, "pinned": 1_763_999_000_000u64}}),
            json!({"id": "ses_deploy", "title": "Deploy checklist", "time": {"updated": 1_763_999_800_000u64}}),
        ],
    );
    record(
        "C1.1",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Opened / default (Pinned + Recent)",
        "switcher.rs, dialog.rs::select_panel",
        "switcher::tests",
        "surface-offset, primary, on-primary, info, success",
        "select_panel with Search input, Pinned & Recent categories, and shortcut footer.",
        &c1,
        (100, 28),
        None,
        false,
        &["Session library", "Design fixture", "Deploy checklist"],
    );
    let _ = crate::switcher::key(&mut c1, Key::Paste("remote".into()), (100, 28));
    record(
        "C1.3",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Searching / loading",
        "switcher.rs",
        "switcher::tests",
        "surface-offset, text-subdued",
        "Shows Searching sessions… before backend search resolves.",
        &c1,
        (100, 28),
        None,
        false,
        &["Searching sessions…"],
    );
    crate::switcher::apply(
        &mut c1,
        crate::switcher::Outcome::Searched {
            query: "remote".into(),
            serial: 1,
            result: Ok(Vec::new()),
        },
    );
    record(
        "C1.4",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "No matches",
        "switcher.rs",
        "switcher::tests",
        "surface-offset, text-subdued",
        "Explicit No sessions found state for unmatched search.",
        &c1,
        (100, 28),
        None,
        false,
        &["No sessions found"],
    );
    crate::switcher::apply(
        &mut c1,
        crate::switcher::Outcome::Searched {
            query: "remote".into(),
            serial: 1,
            result: Err("timeout".into()),
        },
    );
    record(
        "C1.5",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Search error",
        "switcher.rs",
        "switcher::tests",
        "surface-offset, error",
        "Error-ink search failure recovery message.",
        &c1,
        (100, 28),
        None,
        false,
        &["Could not search sessions"],
    );
    crate::switcher::open(&mut c1);
    let _ = crate::switcher::key(&mut c1, Key::Paste("deploy".into()), (100, 28));
    crate::switcher::apply(
        &mut c1,
        crate::switcher::Outcome::Searched {
            query: "deploy".into(),
            serial: 2,
            result: Ok(vec![
                json!({"id": "ses_deploy", "title": "Deploy checklist", "time": {"updated": 1_763_999_800_000u64}}),
            ]),
        },
    );
    record(
        "C1.2",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Filtered results",
        "switcher.rs",
        "switcher::tests",
        "surface-offset, primary, text",
        "Filtered match highlighted in primary band with live search caret.",
        &c1,
        (100, 28),
        None,
        false,
        &["deploy", "Deploy checklist"],
    );
    crate::switcher::open(&mut c1);
    crate::switcher::reload(&mut c1, Vec::new());
    record(
        "C1.6",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Empty inventory",
        "switcher.rs",
        "switcher::tests",
        "surface-offset, text-subdued",
        "Empty state when no sessions exist.",
        &c1,
        (100, 28),
        None,
        false,
        &["No sessions available"],
    );
    crate::switcher::reload(
        &mut c1,
        vec![
            json!({"id": "ses_deploy", "title": "Deploy checklist", "time": {"updated": 1_763_999_800_000u64}}),
        ],
    );
    let _ = crate::switcher::key(&mut c1, Key::Ctrl('a'), (100, 28));
    record(
        "C1.7",
        "C",
        "Session Picker (Search/Pick Sibling)",
        "Archive confirmation",
        "switcher.rs::archive_panel",
        "switcher::tests",
        "surface-offset, text, text-subdued",
        "Dedicated confirmation sub-panel before archiving a session.",
        &c1,
        (100, 28),
        None,
        false,
        &["Archive or remove session", "Deploy checklist"],
    );

    let mut c2 = session();
    c2.providers = vec![
        json!({"id": "antigravity", "name": "Antigravity"}),
        json!({"id": "anthropic", "name": "Anthropic"}),
    ];
    c2.models = vec![
        json!({"providerID": "antigravity", "id": "gemini-4-neon", "name": "Gemini 4 Neon", "enabled": true, "contextWindow": 1_000_000, "variants": ["low", "medium", "high"]}),
        json!({"providerID": "anthropic", "id": "claude-sonnet-4-5", "name": "Claude Sonnet 4.5", "enabled": true, "contextWindow": 200_000, "variants": ["low", "high"]}),
    ];
    c2.transcript.info["model"] =
        json!({"providerID": "antigravity", "id": "gemini-4-neon", "variant": "high"});
    c2.modal = Modal::Models {
        selected: 0,
        filter: Editor::default(),
        stage: crate::model::Stage::List,
    };
    record(
        "C2.1",
        "C",
        "Model Picker (Search/Pick Sibling)",
        "Opened / default (provider groups)",
        "model.rs, dialog.rs::select_panel",
        "model::tests::model_picker_keeps_the_session_visible_around_a_scrolled_dialog",
        "surface-offset, primary, info, text-subdued",
        "Grouped by provider with verified context sizes and current marker.",
        &c2,
        (100, 28),
        None,
        false,
        &["Select model", "Gemini 4 Neon", "Claude Sonnet 4.5"],
    );
    if let Modal::Models { filter, .. } = &mut c2.modal {
        filter.insert("sonnet");
    }
    record(
        "C2.2",
        "C",
        "Model Picker (Search/Pick Sibling)",
        "Filtered search",
        "model.rs, dialog.rs::select_panel",
        "model::tests",
        "surface-offset, primary, text",
        "Narrows list live with search cursor active.",
        &c2,
        (100, 28),
        None,
        false,
        &["sonnet", "Claude Sonnet 4.5"],
    );
    c2.modal = Modal::Models {
        selected: 0,
        filter: Editor::default(),
        stage: crate::model::Stage::Provider {
            integration: "antigravity".into(),
            serial: 1,
            loading: true,
        },
    };
    record(
        "C2.3",
        "C",
        "Model Picker (Search/Pick Sibling)",
        "Loading integration models",
        "model.rs",
        "model::tests",
        "surface-offset, text-subdued",
        "Explicit Loading integration models… title while refreshing.",
        &c2,
        (100, 28),
        None,
        false,
        &["Loading integration models…"],
    );
    c2.modal = Modal::Models {
        selected: 0,
        filter: Editor::default(),
        stage: crate::model::Stage::Variant(
            json!({"providerID": "antigravity", "id": "gemini-4-neon", "enabled": true, "variants": ["low", "medium", "high"]}),
            None,
        ),
    };
    record(
        "C2.4",
        "C",
        "Model Picker (Search/Pick Sibling)",
        "Variant picker (✓ vs focused)",
        "model.rs, history.rs::variant_panel",
        "model::tests::variant_picker_renders_checked_and_focused_rows_independently",
        "surface-offset, primary, on-primary, text",
        "Marks explicit selection with ✓ while highlighting focused row independently.",
        &c2,
        (100, 28),
        None,
        false,
        &["Select variant", "✓", "high"],
    );
    c2.modal = Modal::Models {
        selected: 0,
        filter: Editor::default(),
        stage: crate::model::Stage::List,
    };
    record(
        "C2.5",
        "C",
        "Model Picker (Search/Pick Sibling)",
        "Short terminal (80×12)",
        "model.rs",
        "model::tests::picker_search_and_profile_variant_steps_stay_visible",
        "surface-offset, primary",
        "Compacts vertical padding below 16 rows while keeping title, search, and rows visible.",
        &c2,
        (80, 12),
        None,
        false,
        &["Select model", "Gemini 4 Neon"],
    );

    let mut c3 = session();
    let (ws, _) = crate::workspaces::Workspaces::new();
    c3.modal = Modal::Workspaces(Box::new(ws));
    record(
        "C3.2",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Loading state",
        "workspaces.rs",
        "workspaces::tests",
        "background, text-subdued",
        "Full-screen route showing spinner and Loading workspaces….",
        &c3,
        (100, 24),
        None,
        false,
        &["Loading workspaces…"],
    );
    if let Modal::Workspaces(state) = &mut c3.modal {
        state.apply_page(1, false, Err("unavailable".into()), true);
    }
    record(
        "C3.4",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Error state",
        "workspaces.rs",
        "workspaces::tests",
        "background, error, text-subdued",
        "Inline error heading with retry hint.",
        &c3,
        (100, 24),
        None,
        false,
        &["Could not load workspaces"],
    );
    let (mut ws_empty, _) = crate::workspaces::Workspaces::new();
    ws_empty.apply_page(1, false, Ok((Vec::new(), None)), true);
    c3.modal = Modal::Workspaces(Box::new(ws_empty));
    record(
        "C3.3",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Empty / no matches",
        "workspaces.rs",
        "workspaces::tests",
        "background, info, text-subdued",
        "No workspaces found heading with recovery guidance.",
        &c3,
        (100, 24),
        None,
        false,
        &["No workspaces found"],
    );
    let entries = vec![
        crate::workspaces::Entry {
            project: "prj_1".into(),
            name: Some("ycoding".into()),
            worktree: "/sample".into(),
            directory: "/sample".into(),
            strategy: None,
            branch: None,
            sessions: 4,
            active: 1_763_999_900_000,
            available: true,
            working: Vec::new(),
        },
        crate::workspaces::Entry {
            project: "prj_1".into(),
            name: Some("ycoding".into()),
            worktree: "/sample".into(),
            directory: "/sample/worktrees/review".into(),
            strategy: Some("worktree".into()),
            branch: None,
            sessions: 1,
            active: 1_763_999_800_000,
            available: true,
            working: Vec::new(),
        },
    ];
    let (mut ws_ready, _) = crate::workspaces::Workspaces::new();
    if let Some((generation, directory)) = ws_ready.apply_page(1, false, Ok((entries, None)), true)
    {
        ws_ready.apply_recent(generation, directory, Ok(vec!["Design fixture".into()]));
    }
    c3.modal = Modal::Workspaces(Box::new(ws_ready));
    record(
        "C3.1",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Wide 140×32 two-pane results + details",
        "workspaces.rs",
        "workspaces::tests",
        "background, primary, info, border, text-subdued",
        "The 104-cell workspace pane shows the selected directory and its recent Sessions.",
        &c3,
        (140, 32),
        None,
        false,
        &[
            "Workspaces",
            "ycoding",
            "Available",
            "Recent sessions",
            "Design fixture",
        ],
    );
    record(
        "C3.6",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Narrow 80×24 single-pane",
        "workspaces.rs",
        "workspaces::tests",
        "background, primary, info",
        "Below 94 interior columns the list keeps the full pane and its key hints.",
        &c3,
        (80, 24),
        None,
        false,
        &["Workspaces", "ycoding"],
    );
    if let Modal::Workspaces(state) = &mut c3.modal {
        let _ = state.key(&Key::Down, 120, "/sample");
        let _ = state.key(&Key::Ctrl('d'), 120, "/sample");
    }
    record(
        "C3.5",
        "C",
        "Workspace Picker (Search/Pick Sibling)",
        "Armed destructive delete row",
        "workspaces.rs",
        "workspaces::tests",
        "destructive, on-destructive",
        "The selected copy shows the second press in destructive ink before deletion.",
        &c3,
        (120, 28),
        None,
        false,
        &["again to delete copy"],
    );

    let mut c4 = session();
    c4.modal = Modal::Commands(crate::dialog::Select::default());
    record(
        "C4.1",
        "C",
        "Command Palette (Search/Pick Sibling)",
        "Opened / default",
        "view.rs, palette.rs, dialog.rs::select_panel",
        "view::tests",
        "surface-offset, primary, info, text-subdued",
        "Shared select_panel with Suggested/category groups and right-aligned shortcuts.",
        &c4,
        (100, 28),
        None,
        false,
        &["Commands", "Search"],
    );
    if let Modal::Commands(select) = &mut c4.modal {
        select.filter.insert("review");
    }
    record(
        "C4.2",
        "C",
        "Command Palette (Search/Pick Sibling)",
        "Filtered match",
        "view.rs, palette.rs, dialog.rs::select_panel",
        "view::tests",
        "surface-offset, primary, text",
        "Fuzzy-ranked command matches with live filter text.",
        &c4,
        (100, 28),
        None,
        false,
        &["review"],
    );
    if let Modal::Commands(select) = &mut c4.modal {
        select.filter = Editor::default();
        select.filter.insert("zzzz_unmatched");
    }
    record(
        "C4.3",
        "C",
        "Command Palette (Search/Pick Sibling)",
        "No results",
        "view.rs, dialog.rs::select_panel",
        "view::tests",
        "surface-offset, text-subdued",
        "Subdued No results found message inside select_panel.",
        &c4,
        (100, 28),
        None,
        false,
        &["No results found"],
    );

    let mut c5 = session();
    c5.mcp = vec![
        json!({"name": "browser", "status": {"status": "connected"}}),
        json!({"name": "linear", "status": {"status": "failed", "error": "spawn error"}}),
        json!({"name": "github", "status": {"status": "needs_auth"}}),
    ];
    let mcp_dialog = crate::mcp::Dialog {
        loading: Some("browser".into()),
        ..Default::default()
    };
    c5.modal = Modal::Mcp(Box::new(mcp_dialog));
    record(
        "C5.1",
        "C",
        "MCP Servers Dialog (Search/Pick Sibling)",
        "Connected/connecting/failed/needs_auth",
        "mcp.rs, dialog.rs::select_panel",
        "mcp::tests::mcp_dialog_cells_match_the_bun_oracle",
        "surface-offset, primary, success, error, warning",
        "Status glyphs paired with state words and contextual footer hints.",
        &c5,
        (100, 28),
        None,
        false,
        &["MCP servers", "browser", "linear", "github"],
    );

    let mut c5_dot = session();
    c5_dot.transcript.clock = Some(1_764_000_000_000);
    c5_dot.switcher.dot_threads = vec![
        crate::switcher::DotThreadSummary {
            thread_id: "thr_root".into(),
            kind: "root".into(),
            name: None,
            preview: None,
            status: Some("active".into()),
            updated_at: Some(1_763_999_900),
        },
        crate::switcher::DotThreadSummary {
            thread_id: "thr_notes".into(),
            kind: "thread".into(),
            name: Some("Decision review".into()),
            preview: None,
            status: None,
            updated_at: Some(1_763_999_500),
        },
    ];
    c5_dot.modal = Modal::DotThreads(crate::dialog::Select::default());
    record(
        "C5.2",
        "C",
        "Dot Threads Picker (Search/Pick Sibling)",
        "Cloud threads list",
        "dot_thread.rs::list_panel, dialog.rs::select_panel",
        "dot_thread::tests::dot_threads_dialog_separates_pins_and_archives_cloud_threads",
        "surface-offset, primary, info, text-subdued",
        "Grouped cloud threads with Dot · root badge and relative timestamps.",
        &c5_dot,
        (100, 28),
        None,
        false,
        &["Dot threads", "Dot root", "Decision review"],
    );

    assert_eq!(records.len(), 61);

    if let Ok(dir) = std::env::var("YCODING_CAPTURE_GALLERY_DIR") {
        let path = std::path::Path::new(&dir);
        std::fs::create_dir_all(path).unwrap();
        let payload = json!({
            "count": records.len(),
            "scenes": records,
        });
        std::fs::write(
            path.join("gallery.json"),
            serde_json::to_string(&payload).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn decision_panel_fixtures_match_80x24_and_140x40() {
    use crate::testing::{compare, encode, fixture};
    use decision::Kind::*;

    let cases: [(&str, decision::Kind, Value, &[Key]); 6] = [
        (
            "guardrail",
            Guardrail,
            json!({
                "id": "grq_fixture",
                "action": "shell",
                "reason": "Rewrites Git history on the current branch",
                "ruleIDs": ["destructive-git"],
                "resources": ["git reset --hard HEAD~1"],
                "directories": ["/sample"]
            }),
            &[Key::Tab],
        ),
        (
            "permission",
            Permission,
            json!({
                "id": "per_fixture",
                "action": "shell",
                "resources": ["python scripts/check.py --strict"],
                "save": ["python *"]
            }),
            &[Key::Tab, Key::Tab],
        ),
        (
            "single-choice",
            Question,
            question(json!({
                "question": "Which release channel should publish this build?",
                "options": [
                    {"label": "Stable (Recommended)", "description": "Default channel for verified builds"},
                    {"label": "Beta", "description": "Early preview channel"}
                ]
            })),
            &[],
        ),
        (
            "multi-select",
            Question,
            question(json!({
                "question": "Which verification suites should run?",
                "multiple": true,
                "options": [
                    {"label": "Unit", "description": "Fast crate checks"},
                    {"label": "Integration", "description": "End-to-end binary checks"}
                ]
            })),
            &[Key::Char(' '), Key::Down],
        ),
        (
            "free-text",
            Question,
            question(json!({
                "question": "Describe the rollout note for this change"
            })),
            &[],
        ),
        (
            "form",
            Form,
            json!({
                "id": "frm_fixture",
                "title": "Release settings",
                "fields": [
                    {
                        "key": "replicas",
                        "title": "Worker replicas",
                        "description": "Number of background workers to keep warm",
                        "type": "integer",
                        "required": true,
                        "minimum": 1,
                        "maximum": 8
                    },
                    {
                        "key": "confirm",
                        "title": "Start rollout now",
                        "type": "boolean"
                    }
                ]
            }),
            &[],
        ),
    ];

    let mut failures = Vec::new();
    for size in [(80, 24), (140, 40)] {
        for (name, kind, item, keys) in &cases {
            let mut app = open(*kind, item.clone(), size);
            for key in *keys {
                app.edit(key.clone(), size);
            }
            let frame = view::frame(&app, size);
            let panel = crate::review_dialog::layout(&app, size).dialog.panel;
            let actual = encode(&frame, (panel.x, panel.y, panel.width, panel.lines.len()));
            let stem = format!("decision-{name}-{}x{}", size.0, size.1);
            let file = format!("{stem}.panel");
            failures.extend(compare(&stem, &fixture(&file), &actual));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
