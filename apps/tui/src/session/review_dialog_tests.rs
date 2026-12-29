use super::*;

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
    app.establish_decisions(
        kind,
        vec![decision::Pending::parse(kind, "ses_review", &item).unwrap()],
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

fn screen(app: &App, size: (usize, usize)) -> String {
    crate::testing::grid(&view::frame(app, size))
        .rows()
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
        "resources":[format!("echo {} end-of-command", "界e\u{301}".repeat(350))]})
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
        running,
    });
    for kind in decision::Kind::ALL {
        app.establish_decisions(
            kind,
            decisions
                .iter()
                .filter(|item| item.identity.kind == kind)
                .cloned()
                .collect(),
        );
    }
    app.dock_live_decision();
}

#[test]
fn reviewer_brief_only_docks_a_live_fallback_not_a_hidden_reply_or_durable_review() {
    let mut app = live_session();
    let size = (110, 36);
    sync_live_session(&mut app, 4, true, Vec::new());
    let fields = json!([{"key":"q0","type":"string","title":"Reviewer brief","description":"How should the brief be used?","custom":true,"options":[
        {"value":"Implement brief","label":"Implement brief","description":"Apply the changes"},
        {"value":"Context only","label":"Context only","description":"Use as background"}
    ]}]);
    let replied = |id: &str| json!({"sourceEpoch":"live-epoch","type":"form.replied","data":{"sessionID":"ses_live","id":id,"answer":{"q0":"Context only"}}});
    assert!(!screen(&app, size).contains("LIVE REQUEST"));
    app.apply_decision_event(&replied("frm_hidden"));
    assert!(app.decisions.is_empty());
    assert!(!screen(&app, size).contains("LIVE REQUEST"));
    let form = json!({"id":"frm_fallback","sessionID":"ses_live","title":"Questions","metadata":{"kind":"question"},"fields":fields});
    app.apply_decision_event(
        &json!({"sourceEpoch":"live-epoch","type":"form.created","data":{"form":form}}),
    );
    let live = screen(&app, size);
    for label in [
        "LIVE REQUEST",
        "Reviewer brief",
        "Implement brief",
        "Context only",
        "Reply",
    ] {
        assert!(live.contains(label), "missing {label}: {live}");
    }
    app.apply_decision_event(&replied("frm_fallback"));
    assert!(app.decisions.is_empty());
    let review = json!({"sessionID":"ses_live","kind":"question","itemID":"rev_brief","reason":"unavailable","payload":{"type":"form","title":"Questions","fields":fields}});
    let pending = decision::Pending::parse(decision::Kind::Review, "ses_live", &review).unwrap();
    sync_live_session(&mut app, 5, true, vec![pending]);
    assert!(matches!(app.modal, Modal::None));
    assert!(!screen(&app, size).contains("Implement brief"));
    assert!(app.review_oldest());
    assert!(screen(&app, size).contains("Context only"));
}

#[test]
fn nested_live_question_refreshes_the_waiting_cue_without_stealing_the_draft() {
    let mut app = live_session();
    let size = (100, 28);
    sync_live_session(&mut app, 4, true, Vec::new());
    app.edit(Key::Paste("Keep editing this draft".into()), size);
    app.edit(Key::Left, size);
    app.edit(Key::Ctrl('x'), size);
    app.edit(Key::Char('/'), size);
    assert!(matches!(app.modal, Modal::Commands(_)));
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
    app.apply_decision_event(&created(&form, "live-epoch"));
    assert!(matches!(app.modal, Modal::Commands(_)));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::Decision));
    assert!(screen(&app, size).contains("Choose a destination"));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    app.edit(Key::Escape, size);
    assert!(matches!(app.modal, Modal::None));
    assert!(screen(&app, size).contains("Form pending · Enter to review"));
    sync_live_session(
        &mut app,
        4,
        true,
        vec![decision::Pending::parse(decision::Kind::Form, "ses_live", &form).unwrap()],
    );
    assert!(matches!(app.modal, Modal::None));
    assert!(matches!(app.edit(Key::Char('!'), size), Action::None));
    assert_eq!(app.draft.text(), "Keep editing this draf!t");

    app.apply_decision_event(
        &json!({"sourceEpoch":"live-epoch","type":"form.replied","data":{"sessionID":"ses_live","id":"frm_live"}}),
    );
    assert!(app.decisions.is_empty());
    assert!(screen(&app, size).contains("● Working"));
}

#[test]
fn selected_session_docks_actionable_requests_in_order_without_submitting() {
    use decision::Kind::*;

    let size = (100, 28);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    app.edit(Key::Paste("Unsent prompt".into()), size);
    let mut requests = [
        (Guardrail, json!({"id":"grq_live","sessionID":"ses_live","action":"shell"})),
        (Permission, json!({"id":"per_live","sessionID":"ses_live","action":"read","resources":["fixture"]})),
        (Form, json!({"id":"frm_live","sessionID":"ses_live","title":"Pick target","fields":[{"key":"target","type":"string"}]})),
        (Question, json!({"id":"que_live","sessionID":"ses_live","questions":[{"question":"What next?","options":[]}]})),
    ]
    .into_iter()
    .map(|(kind, item)| decision::Pending::parse(kind, "ses_live", &item).unwrap())
    .collect::<Vec<_>>();
    while let Some(request) = requests.first() {
        sync_live_session(&mut app, 4, true, requests.clone());
        assert!(
            matches!(app.modal, Modal::Decision),
            "{} did not dock",
            request.title
        );
        let visible = screen(&app, size);
        assert!(visible.contains(request.kind_label()), "{visible}");
        if requests.len() > 1 {
            assert!(
                visible.contains(&format!("1 of {}", requests.len())),
                "{visible}"
            );
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
        assert_eq!(app.draft.text(), "Unsent prompt");
        requests.remove(0);
    }
    sync_live_session(&mut app, 4, false, Vec::new());
    assert!(matches!(app.modal, Modal::None));
    assert!(screen(&app, size).contains("Unsent prompt"));
}

#[test]
fn pending_permission_preserves_the_open_team_picker_and_never_admits_the_draft() {
    let size = (100, 28);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    app.edit(Key::Paste("Keep the parent draft".into()), size);
    app.composer.tab = Some(crate::composer::Tab::Subagents);
    let permission = decision::Pending::parse(
        decision::Kind::Permission,
        "ses_live",
        &json!({
            "id":"per_team","sessionID":"ses_live","action":"read","resources":["fixture"]
        }),
    )
    .unwrap();
    sync_live_session(&mut app, 4, true, vec![permission]);
    assert_eq!(
        crate::composer::visible(&app),
        Some(crate::composer::Tab::Subagents)
    );
    assert!(matches!(app.modal, Modal::None));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::Decision));
    assert!(screen(&app, size).contains("Permission · read"));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.draft.text(), "Keep the parent draft");
}

#[test]
fn terminal_execution_keeps_live_feedback_clear_across_a_stale_active_read_and_watermark() {
    let mut app = live_session();
    let size = (100, 28);
    let execution = |kind: &str, seq| {
        json!({"sourceEpoch":"live-epoch","type":format!("session.execution.{kind}"),
            "durable":{"aggregateID":"ses_live","seq":seq},"data":{"sessionID":"ses_live"}})
    };
    let terminal = execution("succeeded", 9);
    sync_live_session(&mut app, 8, true, Vec::new());
    assert!(screen(&app, size).contains("● Working"));
    let mut needs_sync = false;
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(!needs_sync);
    assert!(!screen(&app, size).contains("● Working"));
    sync_live_session(&mut app, 9, true, Vec::new());
    let visible = screen(&app, size);
    assert!(
        visible.contains("ready") && !visible.contains("● Working"),
        "{visible}"
    );

    let mut app = live_session();
    sync_live_session(&mut app, 9, true, Vec::new());
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(!screen(&app, size).contains("● Working"));
    assert!(apply_event(
        &mut app,
        &execution("started", 10),
        &mut needs_sync
    ));
    assert!(screen(&app, size).contains("● Working"));
    assert!(apply_event(&mut app, &terminal, &mut needs_sync));
    assert!(screen(&app, size).contains("● Working"));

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
    assert!(screen(&app, size).contains("● Working"));
}

#[test]
fn defer_keeps_family_reviews_off_the_composer_until_explicit_selection() {
    let size = (110, 32);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    app.establish_autonomy(json!({"revision":1,"effective":{"deferred":true}}));
    app.draft.insert("Check unrelated docs");
    for (id, payload) in [
        (
            "rvw_guard",
            json!({"type":"guardrail","action":"Write report"}),
        ),
        (
            "rvw_permission",
            json!({"type":"permission","action":"read","resources":["fixture"]}),
        ),
        (
            "rvw_question",
            json!({"type":"question","questions":[{"question":"Which plan?","options":[]}]}),
        ),
        (
            "rvw_form",
            json!({"type":"form","title":"Pick target","fields":[{"key":"target","type":"string"}]}),
        ),
    ] {
        let kind = if payload["type"] == "form" {
            "question"
        } else {
            payload["type"].as_str().unwrap()
        };
        app.apply_decision_event(&json!({"type":"session.review.deferred","data":{
            "sessionID":"ses_child","rootSessionID":"ses_live","itemID":id,"sessionTitle":"Worker",
            "reason":"defer_entry","kind":kind,"payload":payload}}));
        assert!(
            matches!(app.modal, Modal::None),
            "unexpected prompt for {id}"
        );
    }
    let requests = app.decisions.clone();
    assert_eq!(requests.len(), 4);
    sync_live_session(&mut app, 5, false, requests);
    let visible = screen(&app, size);
    assert!(
        visible.contains("Review 4") && visible.contains("Check unrelated docs"),
        "{visible}"
    );
    assert!(app.decision_draft.is_none());
    assert!(matches!(
        click_label(&mut app, size, "Review 4"),
        Action::None
    ));
    assert!(matches!(
        click_label(&mut app, size, "Write report"),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::Decision));
    assert!(screen(&app, size).contains("Allow once"));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert_eq!(app.draft.text(), "Check unrelated docs");
    assert!(matches!(app.edit(Key::Enter, size), Action::Send(_)));
    assert_eq!(app.decisions.len(), 4);
    assert!(app.can_write());
    assert!(
        matches!(app.prepare_retry_head(Instant::now()), OutboxDispatch::AdmitHead(id) if id == "ses_live")
    );
    app.establish_autonomy(json!({"revision":2,"effective":{"deferred":false}}));
    app.dock_live_decision();
    assert!(matches!(app.modal, Modal::Decision));
    assert_eq!(app.decisions.len(), 4);
    assert!(matches!(
        app.prepare_retry_head(Instant::now()),
        OutboxDispatch::None
    ));
    app.establish_autonomy(json!({"revision":3,"effective":{"deferred":true}}));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.decisions.len(), 4);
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
                "kind":"guardrail","reason":"defer_entry","payload":{"type":"guardrail","action":"Write report"}}),
        ).unwrap()],
    );
    assert!(matches!(app.modal, Modal::Decision));
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    app.edit(Key::Paste("Parent draft".into()), size);
    let visible = screen(&app, size);
    assert!(visible.contains("Review 1"));
    assert!(visible.contains("Guardrail pending · Enter to review"));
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
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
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
    let Action::Control(Identity::Decision(id), request, _) = app.edit(Key::Enter, size) else {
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
    assert!(matches!(app.modal, Modal::None));
    click_label(&mut app, size, "Review 2");
    for (prompt, draft) in [
        ("First worker question", "Answer for the first worker"),
        ("Second worker question", "Answer for the second worker"),
    ] {
        assert!(matches!(click_label(&mut app, size, prompt), Action::None));
        assert!(matches!(app.modal, Modal::Decision));
        app.edit(Key::Paste(draft.into()), size);
        if prompt == "First worker question" {
            assert!(matches!(app.edit(Key::Enter, size), Action::None));
            app.edit(Key::Paste("Additional detail".into()), size);
        }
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
    app.edit(Key::Tab, size);
    let Action::Control(Identity::Decision(accepted), call, _) = app.edit(Key::Enter, size) else {
        panic!("expected an explicit typed reply")
    };
    assert_eq!(
        call.request["payload"]["decision"]["text"],
        "Answer for the first worker\nAdditional detail"
    );
    app.edit(Key::Escape, size);
    click_label(&mut app, size, "Second worker question");
    assert!(screen(&app, size).contains("Answer for the second worker"));
    app.decision_settled(&accepted);
    assert!(screen(&app, size).contains("Answer for the second worker"));
    app.edit(Key::Escape, size);
    click_label(&mut app, size, "First worker question");
    assert!(!screen(&app, size).contains("Answer for the first worker"));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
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
fn decision_dock_keeps_session_chrome_and_transcript_visible() {
    use decision::Kind::*;
    let size = (192, 51);
    let footer_start =
        size.1 - crate::atelier::bar_rows(size.1) - crate::view::docked_composer_rows(size.1);
    let track = 42..140;
    let sidebar = 142..192;
    let question = json!({"id":"qst_sample","sessionID":"ses_review","questions":[{"question":"Which label?","options":[{"label":"sample","description":"Use the sample label"}]}]});
    let form = json!({"id":"frm_sample","sessionID":"ses_review","title":"Questions","fields":[{"key":"label","type":"string","required":true}]});
    let permission = json!({"id":"per_sample","sessionID":"ses_review","action":"read","resources":["notes/a"],"save":["notes/*"]});
    let mut short_guard = guardrail();
    short_guard["resources"] = json!(["echo sample"]);
    for (kind, item, marker, last_action, capped) in [
        (Question, question, "Which label?", "Reject question", false),
        (Form, form, "Questions", "Cancel request", false),
        (Permission, permission, "Permission · read", "Deny", false),
        (Guardrail, short_guard, "Guardrail", "Cancel request", false),
        (Guardrail, guardrail(), "Guardrail", "Cancel request", true),
    ] {
        let mut app = open_request(kind, item, size);
        app.rail.hidden = false;
        app.rail.open = true;
        app.system_light = false;
        app.transcript.info = json!({"id":"ses_review","title":"Review fixture"});
        app.transcript.messages = vec![
            json!({"id":"msg_latest","type":"user","text":"Latest transcript message","time":{"created":1}}),
        ];
        app.draft.replace("Keep this composer draft");
        let panel = crate::review_dialog::layout(&app, size).dialog.panel;
        let panel_top = panel.y;
        assert_eq!(panel.x..panel.x + panel.width, track);
        assert_eq!(view::activity_columns(&app, size), Some(sidebar.clone()));
        assert_eq!(panel_top + panel.lines.len(), footer_start);
        assert!(panel.lines.len() <= crate::review_dialog::MAX_ROWS);
        if capped {
            assert_eq!(panel.lines.len(), crate::review_dialog::MAX_ROWS);
        } else {
            assert!(
                panel.lines.len() < crate::review_dialog::MAX_ROWS,
                "{kind:?} short request should use natural compact height, got {}",
                panel.lines.len()
            );
        }
        let docked = screen(&app, size);
        let rows: Vec<_> = docked.lines().collect();
        assert!(
            rows[..panel_top]
                .iter()
                .any(|row| row.contains("Latest transcript message"))
        );
        assert!(
            rows[panel_top..footer_start]
                .iter()
                .any(|row| row.contains(marker)),
            "{kind:?}: {docked}"
        );
        assert!(
            rows[panel_top..footer_start]
                .iter()
                .any(|row| row.contains(last_action)),
            "{kind:?}: {docked}"
        );
        assert!(docked.contains("Keep this composer draft"));
        let panel_ink =
            crate::dialog::style(crate::dialog::TEXT, crate::dialog::PANEL, false).background_color;
        let actual = view::frame(&app, size);
        for (row, line) in (panel_top..footer_start).zip(&actual.lines[panel_top..footer_start]) {
            let cells = terminal::cells(line, size.0);
            assert_eq!(
                cells[track.start].0.background_color, panel_ink,
                "first column on row {row}"
            );
            assert_eq!(
                cells[track.end - 1].0.background_color,
                panel_ink,
                "last column on row {row}"
            );
        }
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: panel_top + 1,
                    col: sidebar.start + 1
                },
                size
            ),
            Action::None
        ));
        assert!(matches!(app.modal, Modal::Decision));
        app.edit(Key::Escape, size);
        app.edit(Key::Escape, size);
        let normal = view::frame(&app, size);
        assert!(screen(&app, size).contains("Keep this composer draft"));
        for row in 3..footer_start {
            assert_eq!(
                terminal::cells(&actual.lines[row], size.0)[track.end..],
                terminal::cells(&normal.lines[row], size.0)[track.end..],
                "sidebar row {row}"
            );
        }
        for row in size.1 - crate::atelier::bar_rows(size.1)..size.1 {
            if row == size.1 - 2 {
                let pending_keys = &actual.lines[row].text;
                let chat_keys = &normal.lines[row].text;
                for label in [
                    "↑↓  Move",
                    "↵  Open",
                    "Tab  Actions",
                    "Esc  Back",
                    "F3  Chat",
                ] {
                    assert!(
                        pending_keys.contains(label),
                        "{label} missing from {pending_keys}"
                    );
                }
                for label in ["i  Write", "Tab  Actions", "↵  Compose"] {
                    assert!(
                        chat_keys.contains(label),
                        "{label} missing from {chat_keys}"
                    );
                }
                let backgrounds = |line: &terminal::Line| {
                    terminal::cells(line, size.0)
                        .into_iter()
                        .map(|(ink, _)| ink.background_color)
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    backgrounds(&actual.lines[row]),
                    backgrounds(&normal.lines[row])
                );
                continue;
            }
            assert_eq!(
                terminal::cells(&actual.lines[row], size.0),
                terminal::cells(&normal.lines[row], size.0),
                "footer row {row}"
            );
        }
    }
}

#[test]
fn decision_dock_pages_details_without_moving_controls() {
    let size = (192, 51);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    app.edit(Key::BackTab, size);
    let before = screen(&app, size);
    let selected = before
        .lines()
        .position(|line| line.contains("Cancel request"))
        .unwrap();
    let legend = before
        .lines()
        .position(|line| line.contains("Enter confirm"))
        .unwrap();
    let dock = view::decision_dock(&app, size).unwrap();
    assert!(matches!(
        app.edit(
            Key::Wheel {
                up: false,
                row: 39,
                col: dock.left + 4
            },
            size
        ),
        Action::None
    ));
    assert_ne!(
        screen(&app, size),
        before,
        "the wheel must page within the dock"
    );
    for _ in 0..15 {
        app.edit(Key::PageDown, size);
    }
    let after = screen(&app, size);
    assert!(after.contains("end-of-command"));
    assert!(
        after
            .lines()
            .nth(selected)
            .unwrap()
            .contains("Cancel request")
    );
    assert!(after.lines().nth(legend).unwrap().contains("Enter confirm"));
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("paging must preserve the action selected for confirmation")
    };
    assert_eq!(call.operation, "session.guardrail.request.cancel");
}

#[test]
fn decision_dock_confines_drag_to_its_painted_area() {
    let size = (192, 51);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    app.apply_settings(crate::settings::Settings::with(
        json!({"terminal":{"copy_on_select":true}}),
    ));
    app.transcript.info = json!({"id":"ses_review","title":"Review fixture"});
    app.transcript.messages = vec![
        json!({"id":"msg_latest","type":"user","text":"Outside the decision panel","time":{"created":1}}),
    ];
    let frame = view::frame(&app, size);
    let locate = |text: &str| {
        frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                line.text
                    .find(text)
                    .map(|at| (row, terminal::cell_width(&line.text[..at])))
            })
            .unwrap()
    };
    let (chat_row, chat_col) = locate("Outside the decision panel");
    let (panel_row, panel_col) = locate("◆ Guardrail");
    let dock = view::decision_dock(&app, size).unwrap();
    assert!((dock.top..dock.top + dock.height).contains(&panel_row));
    assert_eq!(panel_col, dock.left + crate::dock::INSET);
    let drag = |app: &mut App, start: (usize, usize), end: (usize, usize)| {
        app.edit(
            Key::MouseDown {
                row: start.0,
                col: start.1,
            },
            size,
        );
        app.edit(
            Key::MouseDrag {
                row: end.0,
                col: end.1,
            },
            size,
        );
        app.edit(
            Key::Click {
                row: end.0,
                col: end.1,
            },
            size,
        )
    };
    assert!(matches!(
        drag(&mut app, (chat_row, chat_col), (chat_row, chat_col + 10)),
        Action::None
    ));
    let last = panel_col + terminal::cell_width("◆ Guardrail") - 1;
    let Action::Copy(text) = drag(&mut app, (panel_row, last), (chat_row, chat_col)) else {
        panic!("expected the panel text to be copied");
    };
    assert_eq!(text.trim(), "◆ Guardrail");
    assert!(matches!(app.modal, Modal::Decision));
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
}

#[test]
fn guardrail_shows_only_allowed_choices_before_explicit_confirmation() {
    for size in [(36, 14), (80, 24), (160, 50)] {
        let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
        let visible = screen(&app, size);
        for label in [
            "Guardrail",
            "Deny",
            "Allow once",
            "Allow for this Session",
            "Show again",
            "Cancel request",
        ] {
            assert!(
                visible.contains(label),
                "{size:?} missing {label}\n{visible}"
            );
        }
        for key in [Key::Enter, Key::PageDown, Key::PageUp] {
            assert!(matches!(app.edit(key, size), Action::None));
            assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
        }
        for key in terminal::decode_input(b"\t\t") {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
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
fn pending_model_switch_allows_one_correlated_decision() {
    let size = (110, 30);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, vec![]);
    app.draft.insert("prompt after switch");
    assert!(matches!(app.edit(Key::Enter, size), Action::Send(_)));
    let model = json!({"providerID":"test","id":"next"});
    app.preferred_models.insert(app.id.clone(), model.clone());
    let switch = app.begin_model_switch("ses_live").unwrap();
    assert_eq!(switch.operation, "session.switchModel");
    assert_eq!(
        switch.request,
        json!({"params":{"sessionID":"ses_live"},"payload":{"model":model}})
    );
    let pending = decision::Pending::parse(
        decision::Kind::Permission,
        "ses_live",
        &json!({"id":"per_wait","sessionID":"ses_live","action":"read","resources":["fixture"]}),
    )
    .unwrap();
    sync_live_session(&mut app, 4, true, vec![pending]);
    app.edit(Key::Tab, size);
    let Action::Control(id, call, label) = app.edit(Key::Enter, size) else {
        panic!("expected decision")
    };
    assert_eq!(call.operation, "session.permission.reject");
    assert_eq!(
        call.request["params"],
        json!({"sessionID":"ses_live","requestID":"per_wait"})
    );
    assert!(!app.can_write());
    assert!(app.control_ready(&id, &call));
    app.busy = Some(Mutation::Control(id.clone(), label));
    assert!(screen(&app, size).contains("Submitting decision"));
    assert!(!app.control_ready(&id, &call));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Queued);
    app.settle_model_switch(Ok(json!({"data":{}})));
    assert!(!app.control_ready(&id, &call));
    assert!(!app.preferred_models.contains_key(&app.id));
    app.busy = None;
    sync_live_session(&mut app, 5, true, vec![]);
    assert!(
        matches!(app.prepare_retry_head(Instant::now()),OutboxDispatch::AdmitHead(id) if id == "ses_live")
    );
}

#[test]
fn live_decision_reconnect_requires_fresh_identity_and_explicit_reselection() {
    let mut app = live_session();
    let size = (130, 36);
    let kind = decision::Kind::Permission;
    let request = decision::Pending::parse(kind, "ses_live", &json!({"sessionID":"ses_live","id":"per_current","action":"shell","resources":["fixture"],"save":["fixture"]})).unwrap();
    sync_live_session(&mut app, 4, false, vec![request.clone()]);
    app.draft.insert("keep my next prompt");
    let Action::Control(identity, call, label) = app.edit(Key::Char('a'), size) else {
        panic!("missing session decision")
    };
    assert_eq!(call.request["payload"]["reply"], "always");
    app.busy = Some(Mutation::Control(identity.clone(), label));
    app.disconnected("disconnected");
    app.bind_connection(app.location.clone(), "live-epoch");
    app.online = true;
    assert!(!app.control_ready(&identity, &call));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    let mut read = DecisionRead::default();
    assert!(read.start());
    read.invalidate();
    assert!(read.settle(Ok(vec![request.clone()])).is_none());
    assert!(read.start());
    assert!(
        read.settle::<Vec<decision::Pending>>(Err(io::Error::other("read failed")))
            .is_none()
    );
    assert!(app.uncertain.contains(&identity));
    read.retry_failed();
    assert!(read.start());
    app.establish_decisions(kind, read.settle(Ok(vec![request])).unwrap());
    assert!(!app.uncertain.contains(&identity));
    assert!(app.decision_draft.as_ref().unwrap().selected.is_none());
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    let Action::Control(again, deny, _) = app.edit(Key::Char('n'), size) else {
        panic!("missing explicit re-selection")
    };
    assert_eq!(again, identity);
    assert_eq!(deny.operation, "session.permission.reject");
    assert!(app.control_ready(&again, &deny));
    assert!(!app.control_ready(&again, &call));
    app.uncertain.insert(again);
    app.status("Decision was not confirmed and will not be retried", true);
    app.establish_decisions(kind, vec![]);
    assert!(!app.notice.contains("not confirmed"));
    assert!(app.decision_draft.is_none() && app.decisions.is_empty());
    assert_eq!(app.draft.text(), "keep my next prompt");
}

#[test]
fn decision_enter_repeat_never_submits_a_request_or_the_preserved_prompt() {
    let size = (100, 28);
    let mut app = live_session();
    sync_live_session(&mut app, 4, false, Vec::new());
    app.edit(Key::Paste("Unsent prompt".into()), size);
    let request = decision::Pending::parse(
        decision::Kind::Permission,
        "ses_live",
        &json!({"id":"per_enter","sessionID":"ses_live","action":"read","resources":["fixture"]}),
    )
    .unwrap();
    sync_live_session(&mut app, 4, false, vec![request]);
    assert!(matches!(app.modal, Modal::Decision));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    app.edit(Key::Tab, size);
    let repeat = terminal::decode_input(b"\x1b[13;1:2u").pop().unwrap();
    assert!(matches!(app.edit(repeat.clone(), size), Action::None));
    let Action::Control(Identity::Decision(_), call, _) = app.edit(Key::Enter, size) else {
        panic!("fresh Enter must send the selected permission decision")
    };
    assert_eq!(call.operation, "session.permission.reject");
    assert_eq!(
        call.request["params"],
        json!({"sessionID":"ses_live","requestID":"per_enter"})
    );
    sync_live_session(&mut app, 4, false, Vec::new());
    assert!(matches!(app.modal, Modal::None));
    app.transcript.info["agent"] = json!("build");
    app.transcript.info["model"] = json!({"providerID":"test","id":"test-model"});
    app.agents = vec![json!({"id":"build","mode":"primary"})];
    app.models = vec![json!({"providerID":"test","id":"test-model","enabled":true})];
    app.catalog.settle(true, None);
    assert!(matches!(app.edit(repeat, size), Action::None));
    assert_eq!(app.draft.text(), "Unsent prompt");
    assert!(matches!(app.edit(Key::Enter, size), Action::Send(_)));
}

#[test]
fn decision_ctrl_g_does_not_submit_a_selected_action() {
    let size = (100, 28);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    app.edit(Key::Tab, size);
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(0));
    assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(0));
}

#[test]
fn paging_reaches_last_detail_and_reverses_immediately_after_overscroll() {
    let size = (40, 15);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    for _ in 0..80 {
        assert!(matches!(app.edit(Key::PageDown, size), Action::None));
    }
    let bottom = screen(&app, size);
    assert!(bottom.contains("of-command"), "{bottom}");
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
            "Permission · read",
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
            "Allow for this Session",
            "session.review.decide",
        ),
        (
            Review,
            review("permission", permission),
            "notes/a",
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
        let expected_index = app.decision_draft.as_ref().unwrap().request.actions.len() - 1;
        assert_eq!(
            app.decision_draft.as_ref().unwrap().selected,
            Some(expected_index)
        );
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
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
        assert!(screen(&app, resized).contains("Choice 23"));
    }
    app.edit(Key::Char(' '), size);
    assert!(
        app.decision_draft
            .as_ref()
            .unwrap()
            .structured
            .as_ref()
            .unwrap()
            .choices()
            .0[23]
            .selected
    );
    app.edit(Key::Down, size);
    app.edit(Key::Paste("界\u{301}".repeat(30)), size);
    for (size, track) in [(size, 1..37), ((140, 40), 32..136), ((32, 12), 1..31)] {
        app.edit(Key::PageDown, size);
        let layout = crate::review_dialog::layout(&app, size);
        let panel = &layout.dialog.panel;
        let (x, y) = panel.cursor.expect("answer owns the caret");
        assert_eq!(view::frame(&app, size).cursor, Some((x as u16, y as u16)));
        assert_eq!(panel.x..panel.x + panel.width, track);
        assert!((panel.x..panel.x + panel.width).contains(&x));
        assert!((panel.y..panel.y + panel.lines.len()).contains(&y));
        assert!(
            !screen(&app, size)
                .lines()
                .any(|line| line.trim_start().starts_with("> "))
        );
        if size.1 >= 14 {
            assert_eq!(
                panel.y + panel.lines.len(),
                size.1
                    - crate::atelier::bar_rows(size.1)
                    - crate::view::docked_composer_rows(size.1)
            );
        } else {
            assert!(panel.width <= 98 && panel.lines.len() <= 13);
            assert!(panel.x > 0 && panel.y > 0);
        }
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
    let index = app
        .decision_draft
        .as_ref()
        .unwrap()
        .request
        .actions
        .iter()
        .position(|action| *action == "Cancel request")
        .unwrap();
    let (row, col) = view::frame(&app, size)
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.text
                .find("Cancel request")
                .map(|at| (row, terminal::cell_width(&line.text[..at])))
        })
        .expect("the Cancel request button is painted");
    for key in [
        Key::Click { row, col: col + 2 },
        Key::Wheel {
            up: false,
            row,
            col: col + 2,
        },
    ] {
        assert!(matches!(app.edit(key, size), Action::None));
        assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(index));
    }
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("mouse selection must be confirmed only by Enter")
    };
    assert_eq!(call.operation, "session.guardrail.request.cancel");
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::None));
    assert!(screen(&app, size).contains("Guardrail pending · Enter to review"));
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
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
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
    for value in ["first line", "界e\u{301}界", "\\u{1b}[31m", "last line"] {
        assert!(text.contains(value), "{value:?} missing");
    }
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn stale_location_form_has_no_actions_until_its_list_recovers() {
    let size = (110, 40);
    let location = Location {
        directory: "/sample".into(),
        workspace_id: Some("wrk_current".into()),
    };
    let mut app = App::new(location.clone(), Selection::Exact("ses_review".into()));
    let mut form = decision::Pending::parse(
        decision::Kind::Form,
        "global",
        &json!({"id":"frm_current","sessionID":"global","title":"Choose a name",
            "fields":[{"key":"name","type":"string","required":true}]}),
    )
    .unwrap();
    form.location = Some(location.clone());
    app.online = true;
    app.fresh = true;
    app.status("Session command failed", true);
    app.settle_location_forms(Ok(vec![form.clone()]));
    app.open_decision(form.clone());
    app.edit(Key::Char('A'), size);
    app.edit(Key::Tab, size);
    let Action::Control(identity, call, _) = app.edit(Key::Enter, size) else {
        panic!("the confirmed Form should be actionable");
    };
    assert_eq!(call.scope, Scope::GlobalForm(location));

    app.settle_location_forms(Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Forms deadline expired",
    )));
    let text = screen(&app, size);
    assert!(
        text.lines()
            .next()
            .unwrap()
            .contains("Session command failed"),
        "the top bar keeps the session failure:\n{text}"
    );
    assert!(
        !text
            .lines()
            .next()
            .unwrap()
            .contains("Forms deadline expired")
    );
    assert!(text.contains("Forms deadline expired"));
    let panel = crate::review_dialog::layout(&app, size).dialog.panel;
    assert!(
        text.lines()
            .skip(panel.y)
            .take(panel.lines.len())
            .any(|line| line.contains("Forms deadline expired"))
    );
    assert!(panel.cursor.is_none());
    assert!(text.contains("Read-only"), "{text}");
    assert!(!text.contains("Cancel request"));
    assert!(!text.contains("Enter confirm"));
    assert!(!app.control_ready(&identity, &call));
    assert!(matches!(
        app.edit(Key::Ctrl('r'), size),
        Action::RefreshForms
    ));
    for key in [Key::Tab, Key::Char('B'), Key::Ctrl('o'), Key::Enter] {
        assert!(matches!(app.edit(key, size), Action::None));
    }

    app.settle_location_forms(Ok(vec![form]));
    let text = screen(&app, size);
    assert!(
        text.lines()
            .next()
            .unwrap()
            .contains("Session command failed")
    );
    assert!(!text.contains("Forms deadline expired"));
    let Action::Control(identity, call, _) = app.edit(Key::Enter, size) else {
        panic!("a fresh list should restore the retained Form actions");
    };
    assert!(app.control_ready(&identity, &call));
    assert_eq!(call.request["payload"]["answer"], json!({"name":"A"}));
}

#[test]
fn location_forms_failure_does_not_render_an_empty_list_or_survive_a_workspace_switch() {
    let size = (110, 40);
    let mut app = App::new(
        Location {
            directory: "/sample".into(),
            workspace_id: Some("wrk_first".into()),
        },
        Selection::Home,
    );
    app.online = true;
    app.fresh = true;
    app.modal = Modal::Decisions(0);
    app.settle_location_forms(Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Forms deadline expired",
    )));
    let text = screen(&app, size);
    assert!(text.contains("Location Forms: Forms deadline expired"));
    assert!(!text.contains("No pending requests"));
    assert!(matches!(
        app.edit(Key::Ctrl('r'), size),
        Action::RefreshForms
    ));

    app.bind_location(Location {
        directory: "/sample".into(),
        workspace_id: Some("wrk_second".into()),
    });
    let text = screen(&app, size);
    assert!(!text.contains("Forms deadline expired"));
    assert!(!text.contains("No pending requests"));
    app.settle_location_forms(Ok(Vec::new()));
    assert!(screen(&app, size).contains("No pending requests"));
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
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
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
                    .any(|row| row.text.contains("Cancel request"))
            );
        }
    }
}

#[test]
fn child_raised_guardrail_docks_immediately_in_root_without_syncing() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    let event = json!({
        "sourceEpoch": "live-epoch",
        "type": "guardrail.asked",
        "data": {
            "id": "grq_child_1",
            "sessionID": "ses_child",
            "rootSessionID": "ses_live",
            "action": "shell",
            "ruleIDs": ["destructive-git"],
            "reason": "Rewrites branch history",
            "resources": ["git reset --hard HEAD~1"]
        }
    });
    assert!(crate::transcript::belongs_to("ses_live", &event));
    app.apply_decision_event(&event);
    assert!(matches!(app.modal, Modal::Decision));
    let draft = app.decision_draft.as_ref().unwrap();
    assert_eq!(app.decision_state(draft), DecisionState::Active);
    let visible = screen(&app, size);
    assert!(visible.contains("Guardrail · destructive-git"), "{visible}");
    assert!(visible.contains("LIVE REQUEST"), "{visible}");
    assert!(!visible.contains("SYNCING"), "{visible}");
    app.edit(Key::Tab, size);
    app.edit(Key::Tab, size);
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("expected guardrail reply");
    };
    assert_eq!(call.operation, "session.guardrail.request.reply");
    assert_eq!(
        call.request,
        json!({"params":{"sessionID":"ses_child","requestID":"grq_child_1"},"payload":{"reply":"once"}})
    );
    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "guardrail.replied",
        "data": {"rootSessionID": "ses_live", "sessionID": "ses_child", "requestID": "grq_child_1"}
    }));
    assert!(matches!(app.modal, Modal::None));
    assert!(app.decision_draft.is_none());
}

#[test]
fn board_and_timeline_review_recovery_in_place() {
    use crate::sheet::View;
    for view in [View::Board, View::Timeline] {
        for size in [(80, 24), (160, 48)] {
            let mut app = live_session();
            app.sheets.view = view;
            app.draft.insert("Keep this draft");
            let recovery = decision::Pending::parse(
                decision::Kind::Review,
                "ses_live",
                &json!({"itemID":"rvw_restart","sessionID":"ses_child","rootSessionID":"ses_live",
                    "kind":"recovery","reason":"restart","sessionTitle":"Worker",
                    "payload":{"type":"recovery","tools":[{"messageID":"msg_child","callID":"call_shell","name":"shell"}]}}),
            ).unwrap();
            sync_live_session(&mut app, 4, false, vec![recovery]);
            let visible = screen(&app, size);
            assert!(
                visible.contains("Restart recovery")
                    && visible.contains("Continue")
                    && visible.contains("Stop"),
                "{view:?}: {visible}"
            );
            assert_eq!(app.sheets.view, view);
            assert!(matches!(app.edit(Key::Enter, size), Action::None));
            app.edit(Key::Escape, size);
            assert!(screen(&app, size).contains("Restart recovery pending"));
            click_label(&mut app, size, "Restart recovery pending");
            assert!(matches!(app.modal, Modal::Decision));
            app.edit(Key::Escape, size);
            click_label(&mut app, size, "Review 1");
            let list = screen(&app, size);
            assert!(
                list.contains("Restart recovery") && list.contains("Esc close"),
                "{list}"
            );
            if view == View::Board {
                click_label(&mut app, size, "Restart recovery");
            } else {
                app.edit(Key::Enter, size);
            }
            assert!(matches!(app.modal, Modal::Decision));
            assert!(screen(&app, size).contains("Continue"));
            app.edit(Key::Escape, size);
            assert_eq!(
                crate::composer::visible(&app),
                Some(crate::composer::Tab::Review)
            );
            app.edit(Key::Enter, size);
            app.edit(Key::Tab, size);
            let Action::Control(Identity::Decision(_), call, _) = app.edit(Key::Enter, size) else {
                panic!("expected one explicit recovery decision");
            };
            assert_eq!(call.operation, "session.review.decide");
            assert_eq!(
                call.request,
                json!({"params":{"sessionID":"ses_child","itemID":"rvw_restart"},
                "payload":{"decision":{"kind":"recovery","choice":"continue"}}})
            );
            assert_eq!(app.sheets.view, view);
            assert_eq!(app.draft.text(), "Keep this draft");
        }
    }
}

#[test]
fn a_restart_hold_docks_one_typed_recovery_decision_instead_of_a_free_text_child_question() {
    use decision::Kind::*;
    let size = (110, 34);
    let mut app = live_session();
    let question = json!({"id":"qst_restart","time":5,"deferred":true,
        "text":"The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."});
    let held = json!({"sessionID":"ses_child","parentID":"ses_live","agent":"build","description":"Fix",
        "state":"waiting","question":question});
    let recovery = json!({"itemID":"rvw_task_restart_ses_child_3","sessionID":"ses_child","rootSessionID":"ses_live",
        "kind":"recovery","reason":"restart","origin":{"questionID":"qst_restart"},
        "payload":{"type":"recovery","tools":[{"messageID":"msg_child","callID":"call_shell","name":"shell"}]}});
    let decisions = [(ChildQuestion, held), (Review, recovery)]
        .iter()
        .filter_map(|(kind, item)| decision::Pending::parse(*kind, "ses_live", item))
        .collect::<Vec<_>>();
    sync_live_session(&mut app, 4, false, decisions);
    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "session.task.updated",
        "data": {"sessionID":"ses_child","parentID":"ses_live","change":{"type":"question_asked","question":question}}
    }));

    assert!(matches!(app.modal, Modal::Decision));
    let visible = screen(&app, size);
    assert!(visible.contains("Restart recovery"), "{visible}");
    assert!(visible.contains("shell"), "{visible}");
    assert!(!visible.contains("Subagent question"), "{visible}");
    assert!(!visible.contains("free text"), "{visible}");
    assert!(!visible.contains("1 of 2"), "{visible}");
    assert_eq!(app.decisions.len(), 1);
    assert_eq!(
        app.decision_draft.as_ref().unwrap().request.actions,
        ["Continue", "Stop"]
    );
    assert!(!app.decision_draft.as_ref().unwrap().request.plain_answer);

    app.edit(Key::Tab, size);
    let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
        panic!("expected a typed recovery decision");
    };
    assert_eq!(call.operation, "session.review.decide");
    assert_eq!(
        call.request,
        json!({"params":{"sessionID":"ses_child","itemID":"rvw_task_restart_ses_child_3"},
            "payload":{"decision":{"kind":"recovery","choice":"continue"}}})
    );
}

#[test]
fn two_queued_requests_show_position_and_settling_docks_second_immediately() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "permission.asked",
        "data": {
            "id": "per_first",
            "sessionID": "ses_live",
            "action": "shell",
            "resources": ["python script.py"],
            "save": ["python *"]
        }
    }));
    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "question.asked",
        "data": {
            "id": "que_second",
            "sessionID": "ses_live",
            "questions": [{"question": "Continue rollout?", "options": [{"label": "Yes"}, {"label": "No"}]}]
        }
    }));
    assert!(matches!(app.modal, Modal::Decision));
    let first = screen(&app, size);
    assert!(first.contains("Permission · shell · 1 of 2"), "{first}");
    assert!(first.contains("python *"), "{first}");
    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "permission.replied",
        "data": {"sessionID": "ses_live", "requestID": "per_first"}
    }));
    assert!(matches!(app.modal, Modal::Decision));
    let second = screen(&app, size);
    assert!(second.contains("Question · choose one"), "{second}");
    assert!(!second.contains("1 of 2"), "{second}");
}

#[test]
fn reconnect_while_pending_syncs_offline_and_recovers_without_hiding_dock() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    let asked = json!({
        "sourceEpoch": "live-epoch",
        "type": "question.asked",
        "data": {
            "id": "que_reconn",
            "sessionID": "ses_live",
            "questions": [{"question": "Release note summary?"}]
        }
    });
    app.apply_decision_event(&asked);
    app.edit(Key::Paste("Draft answer".into()), size);
    assert!(matches!(app.modal, Modal::Decision));
    assert_eq!(
        app.decision_state(app.decision_draft.as_ref().unwrap()),
        DecisionState::Active
    );

    app.disconnected("link dropped");
    assert_eq!(
        app.decision_state(app.decision_draft.as_ref().unwrap()),
        DecisionState::Syncing
    );
    assert!(screen(&app, size).contains("SYNCING"));

    app.bind_connection(app.location.clone(), "live-epoch");
    app.online = true;
    assert_eq!(
        app.decision_state(app.decision_draft.as_ref().unwrap()),
        DecisionState::Active
    );
    let restored = screen(&app, size);
    assert!(restored.contains("LIVE REQUEST"), "{restored}");
    assert!(restored.contains("Draft answer"), "{restored}");

    app.establish_decisions(decision::Kind::Question, Vec::new());
    assert!(matches!(app.modal, Modal::None));
    assert!(app.decision_draft.is_none());
}

#[test]
fn escape_collapses_and_reopens_dock_while_preserving_composer_draft_and_caret() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, true, Vec::new());
    app.edit(Key::Paste("hello world".into()), size);
    app.edit(Key::Left, size);
    app.edit(Key::Left, size);
    let caret_before = app.draft.cursor();

    app.apply_decision_event(&json!({
        "sourceEpoch": "live-epoch",
        "type": "permission.asked",
        "data": {
            "id": "per_collapse",
            "sessionID": "ses_live",
            "action": "edit",
            "resources": ["README.md"]
        }
    }));
    assert!(matches!(app.modal, Modal::Decision));
    app.edit(Key::Escape, size);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "hello world");
    assert_eq!(app.draft.cursor(), caret_before);
    let collapsed = screen(&app, size);
    assert!(
        collapsed.contains("Permission pending · Enter to review"),
        "{collapsed}"
    );
    click_label(&mut app, size, "Permission pending");
    assert!(matches!(app.modal, Modal::Decision));
    app.edit(Key::Escape, size);
    assert!(matches!(app.modal, Modal::None));
    app.draft.clear();
    app.edit(Key::Enter, size);
    assert!(matches!(app.modal, Modal::Decision));
}

#[test]
fn sandbox_command_autonomous_row_and_footer_execution_mode() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, false, Vec::new());
    app.establish_autonomy(json!({
        "mode": "normal",
        "permissions": "manual",
        "guardrails": "manual",
        "answers": "manual",
        "effective": {
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "inherited": {},
            "deferred": false,
            "execution": "sandboxed"
        }
    }));
    let initial = screen(&app, size);
    assert!(initial.contains("Sandboxed"), "{initial}");
    assert_eq!(
        crate::palette::slash(&app, "sandbox"),
        Some(Command::Sandbox)
    );

    let Action::Control(_, call, _) = app.run(Command::Sandbox) else {
        panic!("expected session.autonomy.set");
    };
    assert_eq!(call.operation, "session.autonomy.set");
    assert_eq!(call.request["payload"], json!({"execution": "full_access"}));

    app.establish_autonomy(json!({
        "mode": "normal",
        "permissions": "manual",
        "guardrails": "manual",
        "answers": "manual",
        "execution": "full_access",
        "effective": {
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "inherited": {},
            "deferred": false,
            "execution": "full_access"
        }
    }));
    let full = screen(&app, size);
    assert!(full.contains("Full Access"), "{full}");

    app.modal = Modal::Approval(0);
    for _ in 0..3 {
        app.edit(Key::Down, size);
    }
    assert!(matches!(app.modal, Modal::Approval(3)));
    let dialog = screen(&app, size);
    assert!(dialog.contains("Execution"), "{dialog}");
    assert!(dialog.contains("Full Access"), "{dialog}");
    let Action::Control(_, toggle, _) = app.edit(Key::Right, size) else {
        panic!("expected execution toggle from Autonomous dialog");
    };
    assert_eq!(toggle.operation, "session.autonomy.set");
    assert_eq!(toggle.request["payload"], json!({"execution": "sandboxed"}));
    assert!(matches!(app.edit(Key::Char('s'), size), Action::None));
    assert!(matches!(app.edit(Key::Char('r'), size), Action::None));
}

#[test]
fn msg_goal_restart_continuation_is_labeled_in_transcript_and_pending() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, false, Vec::new());
    app.transcript.messages.push(json!({
        "id": "msg_goal_1234567890abcdef12345678",
        "type": "synthetic",
        "description": "Goal · restart",
        "text": "Inspect interrupted work and continue.",
        "metadata": {"autonomy": {"goal": true, "iteration": 2, "restart": true}},
        "time": {"created": 10}
    }));
    let rendered = screen(&app, size);
    assert!(
        rendered.contains("Goal · resumed after restart"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Inspect interrupted work and continue."),
        "{rendered}"
    );
    app.transcript.pending.push(json!({
        "id": "msg_goal_abcdef1234567890abcdef12",
        "type": "synthetic",
        "delivery": "steer",
        "data": {
            "description": "Goal · restart",
            "text": "Raw steer prompt",
            "metadata": {"autonomy": {"goal": true, "restart": true}}
        }
    }));
    app.open_pending();
    let pending = screen(&app, size);
    assert!(
        pending.contains("steer · Goal · resumed after restart"),
        "{pending}"
    );
}

#[test]
fn msg_goal_adaptive_intervention_is_labeled_in_transcript_and_pending() {
    let size = (110, 34);
    let mut app = live_session();
    sync_live_session(&mut app, 4, false, Vec::new());
    app.transcript.messages.push(json!({
        "id": "msg_goal_realign",
        "type": "synthetic",
        "description": "Goal · Realign",
        "text": "Resume from verified state.",
        "metadata": {"autonomy": {"goal": true, "iteration": 2, "intervention": "realign"}},
        "time": {"created": 10}
    }));
    let rendered = screen(&app, size);
    assert!(rendered.contains("Goal · Realign"), "{rendered}");
    assert!(
        rendered.contains("Resume from verified state."),
        "{rendered}"
    );
    app.transcript.pending.push(json!({
        "id": "msg_goal_realign_pending",
        "type": "synthetic",
        "delivery": "steer",
        "data": {
            "description": "Goal · Realign",
            "text": "Resume from verified state.",
            "metadata": {"autonomy": {"goal": true, "iteration": 2, "intervention": "realign"}}
        }
    }));
    app.open_pending();
    let pending = screen(&app, size);
    assert!(pending.contains("steer · Goal · Realign"), "{pending}");
}

#[test]
fn unflagged_restart_recovery_never_docks_or_answers_as_free_text() {
    use decision::Kind::*;
    let size = (110, 34);
    let mut app = live_session();
    let restart_text = "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box.";
    let unflagged_question = json!({
        "id": "qst_restart",
        "time": 5,
        "text": restart_text
    });
    let held_without_deferred = json!({
        "sessionID": "ses_child",
        "parentID": "ses_live",
        "agent": "build",
        "description": "Fix",
        "state": "waiting",
        "question": unflagged_question
    });
    assert!(
        decision::Pending::parse(ChildQuestion, "ses_live", &held_without_deferred).is_none(),
        "restart recovery child question must never parse as free-text ChildQuestion even without deferred:true"
    );

    let restart_review_subagent = json!({
        "itemID": "rvw_subagent_restart",
        "sessionID": "ses_child",
        "rootSessionID": "ses_live",
        "kind": "subagent_question",
        "reason": "restart",
        "payload": {"type": "subagent_question", "text": "Fallback prompt"}
    });
    assert!(
        decision::Pending::parse(Review, "ses_live", &restart_review_subagent).is_none(),
        "restart-reason subagent_question review must never parse as free text"
    );

    let recovery = json!({
        "itemID": "rvw_task_restart_ses_child_3",
        "sessionID": "ses_child",
        "rootSessionID": "ses_live",
        "kind": "recovery",
        "reason": "restart",
        "payload": {"type": "recovery", "tools": [{"messageID": "msg_child", "callID": "call_shell", "name": "shell"}]}
    });
    let ordinary_for_same_child = json!({
        "sessionID": "ses_child",
        "parentID": "ses_live",
        "agent": "build",
        "description": "Fix",
        "state": "waiting",
        "question": {"id": "qst_other", "time": 6, "text": "Which file should I check?"}
    });
    let decisions = [(ChildQuestion, ordinary_for_same_child), (Review, recovery)]
        .iter()
        .filter_map(|(kind, item)| decision::Pending::parse(*kind, "ses_live", item))
        .collect::<Vec<_>>();
    sync_live_session(&mut app, 4, false, decisions);

    assert_eq!(app.decisions.len(), 1);
    assert_eq!(app.decisions[0].category(), "recovery");
    assert_eq!(
        app.decision_draft.as_ref().unwrap().request.actions,
        ["Continue", "Stop"]
    );
    assert!(!app.decision_draft.as_ref().unwrap().request.plain_answer);

    crate::composer::apply(
        &mut app,
        crate::composer::Outcome::Tasks(
            "ses_live".into(),
            true,
            0,
            Ok((
                json!({"data": [held_without_deferred], "summary": {"total": 1}, "cursor": {}}),
                BTreeMap::new(),
            )),
        ),
    );
    assert!(
        crate::composer::child_question(&app, "ses_live", "ses_child").is_none(),
        "composer must not offer free-text reply for restart recovery child"
    );

    let visible = screen(&app, size);
    assert!(visible.contains("Restart recovery"), "{visible}");
    assert!(!visible.contains("Subagent question"), "{visible}");
    assert!(!visible.contains("free text"), "{visible}");
}

#[test]
fn decision_dock_stays_within_reading_track_on_wide_terminal() {
    let size = (209, 58);
    let mut app = live_session();
    app.rail.open = false;
    app.rail.hidden = true;
    app.transcript.messages = vec![json!({
        "id": "msg_wide",
        "type": "user",
        "text": "Wide terminal transcript anchor",
        "time": {"created": 1}
    })];
    sync_live_session(&mut app, 4, false, Vec::new());

    let before_columns = view::transcript_columns(&app, size);
    let track = 43..205;
    assert_eq!(before_columns.start, track.start + crate::dock::INSET);

    let recovery = decision::Pending::parse(
        decision::Kind::Review,
        "ses_live",
        &json!({
            "itemID": "rvw_wide",
            "sessionID": "ses_child",
            "rootSessionID": "ses_live",
            "kind": "recovery",
            "reason": "restart",
            "payload": {"type": "recovery", "tools": [{"messageID": "msg_child", "callID": "call_shell", "name": "shell"}]}
        }),
    )
    .unwrap();
    app.establish_decisions(decision::Kind::Review, vec![recovery]);
    app.dock_live_decision();
    assert!(matches!(app.modal, Modal::Decision));

    let layout = crate::review_dialog::layout(&app, size);
    let panel = &layout.dialog.panel;
    assert_eq!(
        panel.x, track.start,
        "dock must align with the reading pane after the index"
    );
    assert_eq!(
        panel.width,
        track.len(),
        "dock must not expand to full 209-col terminal width"
    );
    assert!(panel.lines.len() <= crate::review_dialog::MAX_ROWS);
    assert_eq!(
        view::transcript_columns(&app, size),
        before_columns,
        "opening the decision dock must not shift transcript columns to full width"
    );

    let frame = view::frame(&app, size);
    let (row, col) = frame
        .lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(row, line)| {
            line.text.find("Continue   Stop").map(|at| {
                (
                    row,
                    terminal::cell_width(&line.text[..at]) + "Continue   ".len(),
                )
            })
        })
        .expect("Stop action rendered inside the reading pane");
    assert!(track.contains(&col));
    assert!(matches!(
        app.edit(Key::Click { row, col: col + 1 }, size),
        Action::None
    ));
    assert_eq!(app.decision_draft.as_ref().unwrap().selected, Some(1));

    let (esc_row, esc_col) = frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            (row >= panel.y && row < panel.y + panel.lines.len())
                .then(|| {
                    line.text
                        .rfind("esc")
                        .map(|at| (row, terminal::cell_width(&line.text[..at])))
                })
                .flatten()
        })
        .expect("esc close rendered inside the reading pane");
    assert!(matches!(
        app.edit(
            Key::Click {
                row: esc_row,
                col: esc_col + 1
            },
            size
        ),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn a_request_opened_from_the_list_takes_the_page_and_escape_returns_to_the_list() {
    let size = (80, 24);
    let mut app = open_request(decision::Kind::Guardrail, guardrail(), size);
    app.modal = Modal::Decisions(0);
    app.edit(Key::Enter, size);
    let text = screen(&app, size);
    assert!(text.contains("DECISIONS & RECOVERY"), "{text}");
    assert!(text.contains("Guardrail decision"), "{text}");
    assert!(text.contains("All requests"), "{text}");
    app.edit(Key::Escape, size);
    assert!(matches!(app.modal, Modal::Decisions(_)));
}
