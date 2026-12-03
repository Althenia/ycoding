use super::*;
use ratatui::{Terminal, backend::TestBackend};

fn open_request(kind: decision::Kind, item: Value, size: (usize, usize)) -> App {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_review".into()),
    );
    app.online = true;
    app.fresh = true;
    app.decisions
        .push(decision::Pending::parse(kind, "ses_review", &item).unwrap());
    if kind == decision::Kind::Review {
        crate::composer::open_reviews(&mut app);
    } else {
        app.modal = Modal::Decisions(0);
    }
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert!(matches!(app.modal, Modal::Decision));
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    let mut terminal = Terminal::new(TestBackend::new(size.0 as u16, size.1 as u16)).unwrap();
    let source = view::frame(app, size);
    terminal
        .draw(|frame| terminal::render_screen(frame, &source, false))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(size.0)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn click_label(app: &mut App, size: (usize, usize), label: &str) -> Action {
    let frame = view::frame(app, size);
    let (row, col) = frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.text
                .find(label)
                .map(|at| (row, terminal::cell_width(&line.text[..at])))
        })
        .expect("label must be on screen");
    assert!(col + terminal::cell_width(label) <= size.0);
    app.edit(Key::Click { row, col }, size)
}

fn guardrail() -> Value {
    json!({"id":"grq_tail","sessionID":"ses_review","action":"shell","reason":"Review the command",
        "hardReview":true,"resources":[format!("echo {} end-of-command", "界e\u{301}".repeat(350))]})
}

fn live_session() -> App {
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_live".into()),
    );
    app.online = true;
    app.epoch = "live-epoch".into();
    app
}

fn sync_live_session(app: &mut App, seq: u64, running: bool, decisions: Vec<decision::Pending>) {
    let epoch = app.epoch.clone();
    app.establish_snapshot(
        json!({"sourceEpoch":epoch,"session":{"id":"ses_live","location":{"directory":app.location.directory}},
            "watermark":{"aggregateID":"ses_live","seq":seq},"messages":[]}),
        &epoch,
        "ses_live",
    )
    .unwrap();
    app.establish_autonomy(Value::Null);
    app.establish_controls(SessionControls {
        pending: Vec::new(),
        decisions,
        running,
    });
}

#[test]
fn nested_live_question_refreshes_the_waiting_cue_without_stealing_the_draft() {
    let mut app = live_session();
    let size = (100, 28);
    sync_live_session(&mut app, 4, true, Vec::new());
    app.edit(Key::Paste("Keep editing this draft".into()), size);
    let mut form = json!({"id":"frm_live","sessionID":"ses_other","title":"Choose a destination",
        "fields":[{"key":"destination","type":"string","required":true}]});
    let created = |form: &Value, epoch: &str| json!({"sourceEpoch":epoch,"type":"form.created","data":{"form":form}});
    let mut needs_sync = false;
    assert!(!crate::transcript::belongs_to(
        "ses_live",
        &created(&form, "live-epoch")
    ));
    assert!(apply_event(
        &mut app,
        &created(&form, "live-epoch"),
        &mut needs_sync
    ));
    assert!(!needs_sync);
    form["sessionID"] = json!("ses_live");
    assert!(!apply_event(
        &mut app,
        &created(&form, "wrong-epoch"),
        &mut needs_sync
    ));
    assert!(!needs_sync);
    assert!(crate::transcript::belongs_to(
        "ses_live",
        &created(&form, "live-epoch")
    ));
    assert!(apply_event(
        &mut app,
        &created(&form, "live-epoch"),
        &mut needs_sync
    ));
    assert!(
        needs_sync,
        "a Session Form must invalidate the pending-request read"
    );
    sync_live_session(
        &mut app,
        4,
        true,
        vec![decision::Pending::parse(decision::Kind::Form, "ses_live", &form).unwrap()],
    );
    let visible = screen(&app, size);
    assert!(visible.contains("awaiting input"), "{visible}");
    assert!(visible.contains("Keep editing this draft"), "{visible}");
    assert!(matches!(app.modal, Modal::None));
    assert!(matches!(app.edit(Key::Char('!'), size), Action::None));
    assert_eq!(app.draft.text(), "Keep editing this draft!");
    assert!(matches!(
        click_label(&mut app, size, "? awaiting input"),
        Action::None
    ));
    assert!(screen(&app, size).contains("Choose a destination"));
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    app.edit(Key::Escape, size);
    app.edit(Key::Escape, size);
    assert_eq!(app.draft.text(), "Keep editing this draft!");

    needs_sync = false;
    assert!(apply_event(
        &mut app,
        &json!({"sourceEpoch":"live-epoch","type":"form.replied","data":{"sessionID":"ses_live","id":"frm_live"}}),
        &mut needs_sync
    ));
    assert!(needs_sync);
    sync_live_session(&mut app, 4, true, Vec::new());
    assert!(screen(&app, size).contains("cooking"));
}

#[test]
fn terminal_execution_keeps_cooking_clear_across_a_stale_active_read_and_watermark() {
    let mut app = live_session();
    let size = (100, 28);
    let execution = |kind: &str, seq| {
        json!({"sourceEpoch":"live-epoch","type":format!("session.execution.{kind}"),
            "durable":{"aggregateID":"ses_live","seq":seq},"data":{"sessionID":"ses_live"}})
    };
    let terminal = execution("succeeded", 9);
    sync_live_session(&mut app, 8, true, Vec::new());
    assert!(screen(&app, size).contains("cooking"));
    let mut needs_sync = false;
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(needs_sync);
    assert!(!screen(&app, size).contains("cooking"));
    sync_live_session(&mut app, 9, true, Vec::new());
    let visible = screen(&app, size);
    assert!(
        visible.contains("ready") && !visible.contains("cooking"),
        "{visible}"
    );

    let mut app = live_session();
    sync_live_session(&mut app, 9, true, Vec::new());
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(!screen(&app, size).contains("cooking"));
    assert!(apply_event(
        &mut app,
        &execution("started", 10),
        &mut needs_sync
    ));
    assert!(screen(&app, size).contains("cooking"));
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(screen(&app, size).contains("cooking"));

    let mut app = live_session();
    sync_live_session(&mut app, 9, true, Vec::new());
    assert!(apply_event(
        &mut app,
        &json!({"sourceEpoch":"live-epoch","type":"session.status","data":{"sessionID":"ses_live","status":{"type":"idle"}}}),
        &mut needs_sync
    ));
    sync_live_session(&mut app, 9, true, Vec::new());
    assert!(screen(&app, size).contains("ready"));
    assert!(apply_event(
        &mut app,
        &execution("started", 10),
        &mut needs_sync
    ));
    assert!(screen(&app, size).contains("cooking"));
}

#[test]
fn team_review_editor_returns_to_its_tab_without_spending_a_decision_on_escape() {
    let mut app = live_session();
    let size = (100, 28);
    sync_live_session(
        &mut app,
        4,
        false,
        vec![decision::Pending::parse(
            decision::Kind::Review,
            "ses_live",
            &json!({"itemID":"rvw_sample","sessionID":"ses_child","rootSessionID":"ses_live","sessionTitle":"Worker",
                "kind":"guardrail","reason":"defer_entry","payload":{"type":"guardrail","action":"Write report","hardReview":true}}),
        ).unwrap()],
    );
    app.edit(Key::Paste("Parent draft".into()), size);
    let visible = screen(&app, size);
    assert!(visible.contains("Review 1"));
    assert!(!visible.contains("awaiting input"));
    assert!(matches!(
        click_label(&mut app, size, "Review 1"),
        Action::None
    ));
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::Review)
    );
    assert!(matches!(
        click_label(&mut app, size, "Write report"),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Decision));
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::Review)
    );
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "Parent draft");

    app.edit(Key::Enter, size);
    assert!(matches!(app.modal, Modal::Decision));
    app.edit(Key::BackTab, size);
    let Action::Control(Identity::Decision(id), request, _) = app.edit(Key::Ctrl('g'), size) else {
        panic!("expected a typed decision")
    };
    assert_eq!(request.operation, "session.review.decide");
    assert_eq!(
        request.request["params"],
        json!({"sessionID":"ses_child","itemID":"rvw_sample"})
    );
    app.decision_settled(&id);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::Review)
    );
    assert_eq!(app.draft.text(), "Parent draft");
}

#[test]
fn team_review_keeps_each_pending_answer_draft_when_switching_rows() {
    let mut app = live_session();
    let size = (100, 28);
    let review = |id: &str, owner: &str, prompt: &str| {
        decision::Pending::parse(
            decision::Kind::Review,
            "ses_live",
            &json!({"itemID":id,"sessionID":owner,"rootSessionID":"ses_live","kind":"subagent_question",
                "reason":"defer_entry","payload":{"type":"subagent_question","text":prompt}}),
        )
        .unwrap()
    };
    let first = review("rvw_first", "ses_first", "First worker question");
    let second = review("rvw_second", "ses_second", "Second worker question");
    sync_live_session(&mut app, 4, false, vec![first.clone(), second.clone()]);
    click_label(&mut app, size, "Review 2");
    for (prompt, draft) in [
        ("First worker question", "Answer for the first worker"),
        ("Second worker question", "Answer for the second worker"),
    ] {
        assert!(matches!(click_label(&mut app, size, prompt), Action::None));
        assert!(matches!(app.modal, Modal::Decision));
        app.edit(Key::Paste(draft.into()), size);
        assert!(screen(&app, size).contains(draft));
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
    }
    sync_live_session(&mut app, 5, false, vec![second.clone(), first.clone()]);
    click_label(&mut app, size, "First worker question");
    let visible = screen(&app, size);
    assert!(visible.contains("Answer for the first worker"), "{visible}");
    assert!(
        !visible.contains("Answer for the second worker"),
        "{visible}"
    );
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    app.edit(Key::Tab, size);
    let Action::Control(Identity::Decision(accepted), _, _) = app.edit(Key::Ctrl('g'), size) else {
        panic!("expected an explicit typed reply")
    };
    app.edit(Key::Escape, size);
    click_label(&mut app, size, "Second worker question");
    assert!(screen(&app, size).contains("Answer for the second worker"));
    app.decision_settled(&accepted);
    assert!(screen(&app, size).contains("Answer for the second worker"));
    app.edit(Key::Escape, size);
    click_label(&mut app, size, "First worker question");
    assert!(!screen(&app, size).contains("Answer for the first worker"));
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    app.edit(Key::Escape, size);

    let changed = review("rvw_second", "ses_second", "Revised worker question");
    sync_live_session(&mut app, 6, false, vec![first.clone(), changed]);
    click_label(&mut app, size, "Revised worker question");
    assert!(!screen(&app, size).contains("Answer for the second worker"));
    app.edit(Key::Paste("Draft for the revised question".into()), size);
    app.edit(Key::Escape, size);
    sync_live_session(&mut app, 7, false, vec![first.clone()]);
    sync_live_session(
        &mut app,
        8,
        false,
        vec![
            first.clone(),
            review("rvw_second", "ses_second", "Revised worker question"),
        ],
    );
    click_label(&mut app, size, "Revised worker question");
    assert!(!screen(&app, size).contains("Draft for the revised question"));
    app.edit(Key::Escape, size);
    click_label(&mut app, size, "First worker question");
    app.edit(Key::Paste("Draft on the first backend".into()), size);
    app.edit(Key::Escape, size);
    app.bind_connection(app.location.clone(), "new-backend-epoch");
    sync_live_session(&mut app, 1, false, vec![first]);
    click_label(&mut app, size, "First worker question");
    assert!(!screen(&app, size).contains("Draft on the first backend"));
}

#[test]
fn guardrail_shows_only_allowed_choices_before_explicit_confirmation() {
    for size in [(36, 14), (80, 24), (160, 50)] {
        let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
        let visible = screen(&app, size);
        for label in [
            "Guardrail review",
            "Deny",
            "Allow once",
            "Show again",
            "Cancel request",
        ] {
            assert!(
                visible.contains(label),
                "{size:?} missing {label}\n{visible}"
            );
        }
        assert!(!visible.contains("Allow for this Session"));
        for key in [Key::Ctrl('g'), Key::Enter, Key::PageDown, Key::PageUp] {
            assert!(matches!(app.edit(key, size), Action::None));
            assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
        }
        for key in terminal::decode_input(b"\t\t") {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        let Action::Control(_, call, _) = app.edit(Key::Ctrl('g'), size) else {
            panic!("expected a decision")
        };
        assert_eq!(call.operation, "session.guardrail.request.reply");
        assert_eq!(
            call.request,
            json!({"params":{"sessionID":"ses_review","requestID":"grq_tail"},"payload":{"reply":"once"}})
        );
    }
}

#[test]
fn paging_reaches_last_detail_and_reverses_immediately_after_overscroll() {
    let size = (40, 15);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    for _ in 0..80 {
        assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    }
    let bottom = screen(&app, size);
    assert!(bottom.contains("grq_tail"), "{bottom}");
    assert!(matches!(app.edit(Key::PageUp, size), Action::None));
    assert_ne!(
        screen(&app, size),
        bottom,
        "Page Up at the end must move on the first press"
    );
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
}

#[test]
fn live_and_deferred_requests_render_their_typed_choices_and_preserve_scope() {
    use decision::Kind::*;
    let form = json!({"type":"form","title":"Deployment label","fields":[{"key":"label","type":"string"}]});
    let question = json!({"type":"question","questions":[{"question":"Which label?","options":[{"label":"sample","description":"Use the sample label"}]}]});
    let permission =
        json!({"type":"permission","action":"read","resources":["notes/a"],"save":["notes/*"]});
    let guard = json!({"type":"guardrail","action":"shell","reason":"Outside the workspace","hardReview":true});
    let child = json!({"type":"subagent_question","text":"Which path?"});
    let recovery = json!({"type":"recovery","tools":[{"name":"write"}]});
    let review = |kind: &str, payload: Value| json!({"kind":kind,"itemID":"rev_sample","reason":"disabled","payload":payload});
    let cases = [
        (
            Permission,
            permission.clone(),
            "Permission request",
            "Allow for this Session",
            "session.permission.reply",
        ),
        (
            Form,
            form.clone(),
            "Deployment label",
            "Cancel request",
            "session.form.cancel",
        ),
        (
            Question,
            question.clone(),
            "Which label?",
            "Reject question",
            "session.question.reject",
        ),
        (
            ChildQuestion,
            json!({"sessionID":"ses_child","parentID":"ses_review","question":{"id":"ques_child","text":"Which path?"}}),
            "Which path?",
            "Reply",
            "session.subagent.answer",
        ),
        (
            Review,
            review("guardrail", guard),
            "Outside the workspace",
            "Allow once",
            "session.review.decide",
        ),
        (
            Review,
            review("permission", permission),
            "notes/*",
            "Allow for this Session",
            "session.review.decide",
        ),
        (
            Review,
            review("question", form),
            "Deployment label",
            "Dismiss",
            "session.review.decide",
        ),
        (
            Review,
            review("question", question),
            "Which label?",
            "Dismiss",
            "session.review.decide",
        ),
        (
            Review,
            review("subagent_question", child),
            "Which path?",
            "Dismiss",
            "session.review.decide",
        ),
        (
            Review,
            review("recovery", recovery),
            "Restart recovery",
            "Stop",
            "session.review.decide",
        ),
    ];
    for (kind, mut item, prompt, choice, operation) in cases {
        if item.get("sessionID").is_none() {
            item["sessionID"] = json!("ses_review");
        }
        item["id"] = json!("req_sample");
        let size = (110, 36);
        let mut app = open_request(kind, item, size);
        let visible = screen(&app, size);
        assert!(
            visible.contains(prompt),
            "{kind:?} missing {prompt}:\n{visible}"
        );
        assert!(visible.contains(choice));
        if kind == ChildQuestion {
            app.edit(Key::Paste("src/界".into()), size);
        }
        assert!(matches!(app.edit(Key::BackTab, size), Action::None));
        assert!(screen(&app, size).contains(&format!("▸ {choice}")));
        let Action::Control(_, call, _) = app.edit(Key::Ctrl('g'), size) else {
            panic!("missing {operation}")
        };
        assert_eq!(call.operation, operation);
        if kind == Review {
            assert_eq!(
                call.request["params"],
                json!({"sessionID":"ses_review","itemID":"rev_sample"})
            );
            let decision = &call.request["payload"]["decision"];
            match choice {
                "Dismiss" => assert_eq!(decision["dismissed"], true),
                "Stop" => assert_eq!(decision["choice"], "stop"),
                "Allow once" => assert_eq!(decision["reply"], "once"),
                "Allow for this Session" => assert_eq!(decision["reply"], "always"),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn option_focus_and_answer_caret_remain_visible_while_paging_and_resizing() {
    let size = (38, 14);
    let options: Vec<_> = (0..24).map(|n| json!({"label":format!("Choice {n}"),"description":"A long multilingual description 界界界界界界界界界"})).collect();
    let mut app = open_request(
        decision::Kind::Question,
        json!({"id":"qst_sample","sessionID":"ses_review","questions":[{"question":"Pick a label","options":options}]}),
        size,
    );
    for _ in 0..23 {
        assert!(matches!(app.edit(Key::Down, size), Action::None));
    }
    for resized in [size, (120, 32), (32, 12)] {
        assert!(screen(&app, resized).contains("▸ [ ] Choice 23"));
    }
    app.edit(Key::Char(' '), size);
    assert!(screen(&app, size).contains("▸ [x] Choice 23"));
    app.edit(Key::Down, size);
    app.edit(Key::Paste("界\u{301}".repeat(30)), size);
    for size in [size, (140, 40), (32, 12)] {
        app.edit(Key::PageDown, size);
        let layout = crate::review_dialog::layout(&app, size);
        let panel = &layout.dialog.panel;
        let (x, y) = panel.cursor.expect("answer owns the caret");
        assert!((panel.x..panel.x + panel.width).contains(&x));
        assert!((panel.y..panel.y + panel.lines.len()).contains(&y));
        assert!(screen(&app, size).contains("> "));
        assert!(panel.width <= 98 && panel.lines.len() <= 26);
        assert!(panel.x > 0 && panel.y > 0);
        assert!(
            panel
                .lines
                .iter()
                .all(|line| terminal::cell_width(&line.text) == panel.width)
        );
    }
}

#[test]
fn click_selects_exact_action_and_escape_restores_request_even_after_reordering() {
    let size = (80, 24);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    app.decisions.insert(
        0,
        decision::Pending::parse(
            decision::Kind::Form,
            "ses_review",
            &json!({"id":"frm_before","sessionID":"ses_review","fields":[]}),
        )
        .unwrap(),
    );
    let dialog = crate::review_dialog::layout(&app, size).dialog;
    let &(row, index) = dialog.options.last().unwrap();
    for key in [
        Key::Click {
            row: dialog.panel.y + row,
            col: dialog.panel.x + 4,
        },
        Key::Wheel {
            up: false,
            row: dialog.panel.y + row,
            col: dialog.panel.x + 4,
        },
        Key::Enter,
    ] {
        assert!(matches!(app.edit(key, size), Action::None));
        assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(index));
    }
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::Decisions(1)));
}

#[test]
fn submission_feedback_is_bound_to_the_open_request() {
    let size = (80, 24);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    let id = Identity::Decision(app.decisions[0].identity.clone());
    app.busy = Some(Mutation::Control(id.clone(), "Decision"));
    assert!(screen(&app, size).contains("Submitting decision"));
    app.busy = None;
    app.uncertain.insert(id);
    assert!(screen(&app, size).contains("Decision outcome uncertain"));
    app.uncertain.clear();
    app.decisions.clear();
    assert!(screen(&app, size).contains("Request is no longer current"));
    app.edit(Key::Tab, size);
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    assert!(screen(&app, size).contains("not pending"));
}

#[test]
fn paged_command_preserves_line_breaks_wide_graphemes_and_escaped_controls() {
    let size = (38, 14);
    let mut request = guardrail();
    request["resources"] = json!(["first line\n界e\u{301}界\n\u{1b}[31m\nlast line"]);
    let mut app = open_request(decision::Kind::Guardrail, request, size);
    let mut rendered = Vec::new();
    for _ in 0..40 {
        // Read the actual frame, including overlays and terminal sanitization.
        rendered.extend(
            view::frame(&app, size)
                .lines
                .into_iter()
                .map(|row| row.text),
        );
        app.edit(Key::PageDown, size);
    }
    let text = rendered.join("\n");
    for value in [
        "first line",
        "界e\u{301}界",
        "\\u{1b}[31m",
        "last line",
        "grq_tail",
    ] {
        assert!(text.contains(value), "{value:?} missing");
    }
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn reopened_location_form_with_changed_fields_starts_with_no_decision() {
    let size = (80, 24);
    let location_form = |label: &str| {
        let mut form = decision::Pending::parse(
            decision::Kind::Form,
            "global",
            &json!({
                "id":"frm_same","sessionID":"global","title":"Choose",
                "fields":[{"key":"name","title":label,"type":"string","required":true}]
            }),
        )
        .unwrap();
        form.location = Some(Location {
            directory: "/sample".into(),
            workspace_id: None,
        });
        form
    };
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.online = true;
    app.fresh = true;
    app.forms_fresh = true;
    app.decisions.push(location_form("Old name"));
    app.modal = Modal::Decisions(0);
    for key in [Key::Enter, Key::Char('x'), Key::Tab] {
        app.edit(key, size);
    }
    app.decisions[0] = location_form("New name");
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    app.edit(Key::Escape, size);
    app.edit(Key::Enter, size);
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
    let text = screen(&app, size);
    assert!(text.contains("New name"));
    assert!(!text.contains("> x"));
}

#[test]
fn reduced_viewports_keep_the_current_action_inside_the_panel() {
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), (80, 24));
    app.edit(Key::BackTab, (80, 24));
    for (width, height) in [(0, 0), (1, 1), (22, 8), (32, 12), (80, 24), (200, 60)] {
        let layout = crate::review_dialog::layout(&app, (width, height));
        let panel = &layout.dialog.panel;
        assert!(panel.x + panel.width <= width);
        assert!(panel.y + panel.lines.len() <= height);
        for line in &panel.lines {
            assert!(terminal::cell_width(&line.text) <= panel.width);
        }
        if width >= 22 {
            assert!(
                panel
                    .lines
                    .iter()
                    .any(|row| row.text.contains("▸ Cancel request"))
            );
        }
    }
}
