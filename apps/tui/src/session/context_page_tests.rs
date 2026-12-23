use super::*;

fn app() -> App {
    App::new(
        Location {
            directory: "/repo".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_test".into()),
    )
}

fn step(id: &str, used: u64, calls: u64) -> Value {
    json!({"id":id,"type":"assistant","cost":0.02,
        "tokens":{"input":used,"output":0,"reasoning":0,"cache":{"read":10,"write":0}},
        "diagnostics":{"contextUsed":used,"contextLimit":1000,
            "contextBreakdown":{"system":100,"tools":50,"user":30,"assistant":20,"reasoning":0,"toolCalls":calls,"other":0}},
        "content":[
            {"type":"tool","name":"shell","state":{"input":{},"content":[{"type":"text","text":"x".repeat(58)}]}},
            {"type":"tool","name":"grep","state":{"input":{},"content":[{"type":"text","text":"y".repeat(28)}]}}]})
}

fn text(app: &App, size: (usize, usize)) -> String {
    view::frame(app, size)
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn measured_session_shows_ring_five_categories_history_and_expands_tool_results() {
    for size in [(80, 24), (140, 42)] {
        let mut app = app();
        app.transcript.messages.push(step("msg_1", 200, 0));
        app.transcript.messages.push(step("msg_2", 400, 90));
        app.run(Command::Context);
        let page = text(&app, size);
        for needle in [
            "40%",
            "Used       400",
            "Limit      1,000",
            "Remaining  600",
            "Turn history · turn 2 of 2",
            "Conversation",
            "Tool results",
            "Source files",
            "Memory",
            "Instructions",
        ] {
            assert!(page.contains(needle), "{needle} at {size:?}:\n{page}");
        }
        app.edit(Key::Down, size);
        app.edit(Key::Enter, size);
        let page = text(&app, size);
        let value = |label: &str| {
            page.lines()
                .find(|line| line.contains(label))
                .and_then(|line| line.split('~').nth(1))
                .and_then(|number| number.trim().parse::<u64>().ok())
                .unwrap_or_else(|| panic!("{label}:\n{page}"))
        };
        assert_eq!(
            value("Shell output") + value("Search results"),
            90,
            "{page}"
        );
        app.edit(Key::Left, size);
        let page = text(&app, size);
        assert!(
            page.contains("turn 1 of 2") && page.contains("Used       200"),
            "{page}"
        );
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
    }
}

#[test]
fn compacted_history_marks_the_boundary_with_its_reported_counts() {
    let mut app = app();
    app.transcript.messages.push(
        json!({"id":"msg_c","type":"compaction","status":"completed",
        "metrics":{"inputTokens":900,"retainedTokens":120}}),
    );
    app.transcript.messages.push(step("msg_3", 150, 0));
    app.run(Command::Context);
    let page = text(&app, (80, 24));
    assert!(
        page.contains("┊ compaction before this turn: 900 → 120 tokens"),
        "{page}"
    );
}

#[test]
fn unmeasured_session_reads_as_unknown_and_keeps_the_draft() {
    let mut app = app();
    app.draft.insert("keep me");
    app.run(Command::Context);
    let page = text(&app, (80, 24));
    assert!(page.contains("No measured turn yet"), "{page}");
    assert!(
        page.contains("Used       —") && page.contains("no measured step"),
        "{page}"
    );
    app.edit(Key::Enter, (80, 24));
    assert!(text(&app, (80, 24)).contains("Not measured"));
    app.edit(Key::Escape, (80, 24));
    assert_eq!(app.draft.text(), "keep me");
}

#[test]
fn the_context_source_switches_to_a_subagent_and_back_when_it_ends_or_disappears() {
    let size = (110, 50);
    let mut app = app();
    app.id = Some("ses_test".into());
    app.transcript.messages.push(step("msg_parent", 400, 0));
    let task = |state: &str| json!({"sessionID":"ses_child","parentID":"ses_test","agent":"explore","description":"Read docs","state":state});
    app.composer.page = Some(crate::composer::Page::listing(
        "ses_test",
        vec![task("running")],
    ));
    app.run(Command::Context);
    assert!(text(&app, size).contains("Used       400"));
    assert!(matches!(
        app.edit(Key::Char('s'), size),
        Action::ContextSource(child) if child == "ses_child"
    ));
    let reading = text(&app, size);
    assert!(
        reading.contains("Context breakdown · explore · Read docs")
            && reading.contains("Reading this subagent's context…")
            && !reading.contains("Used       400"),
        "{reading}"
    );
    app.context_source(
        "ses_child",
        Ok(Box::new(crate::context_page::Child {
            messages: vec![step("msg_child", 150, 0)],
            older: false,
            diagnostics: None,
        })),
    );
    let child = text(&app, size);
    assert!(
        child.contains("Used       150") && child.contains("Limit      1,000"),
        "{child}"
    );
    app.composer.page = Some(crate::composer::Page::listing(
        "ses_test",
        vec![task("completed")],
    ));
    let ended = text(&app, size);
    assert!(
        ended.contains("explore · Read docs ended · showing the parent Session")
            && ended.contains("Used       400")
            && !ended.contains("Used       150"),
        "{ended}"
    );
    app.composer.page = Some(crate::composer::Page::listing("ses_test", Vec::new()));
    let gone = text(&app, size);
    assert!(
        gone.contains("explore · Read docs is no longer available")
            && gone.contains("Used       400"),
        "{gone}"
    );
}

#[test]
fn turns_before_a_compaction_are_read_only_when_an_earlier_turn_is_opened() {
    let size = (110, 50);
    let mut app = app();
    app.id = Some("ses_test".into());
    let compaction = json!({"id":"msg_c","type":"compaction","status":"completed",
        "metrics":{"inputTokens":900}});
    app.transcript.messages.push(compaction.clone());
    app.transcript.messages.push(step("msg_3", 150, 0));
    app.run(Command::Context);
    assert!(text(&app, size).contains("turn 1 of 1 · older turns not loaded"));
    assert!(matches!(app.edit(Key::Left, size), Action::ContextHistory(id) if id == "ses_test"));
    assert!(matches!(app.edit(Key::Left, size), Action::None));
    app.context_history(
        "ses_test",
        Ok(vec![
            step("msg_1", 200, 0),
            step("msg_2", 400, 0),
            compaction,
        ]),
    );
    let page = text(&app, size);
    assert!(
        page.contains("turn 2 of 3") && page.contains("Used       400"),
        "{page}"
    );
    app.edit(Key::Right, size);
    let page = text(&app, size);
    assert!(
        page.contains("compaction before this turn: 900 → not reported tokens"),
        "{page}"
    );
}

#[test]
fn a_removed_child_returns_to_its_parent_without_a_raw_error() {
    for by in ["stream", "read", "event"] {
        let mut app = app();
        app.id = Some("ses_child".into());
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"explore"});
        match by {
            "stream" => app.settle_session_ended("ses_child", "track ended"),
            "read" => app.sync_failed(
                "ses_child",
                &io::Error::new(io::ErrorKind::NotFound, "session.get failed"),
            ),
            _ => app.observe_removal(
                &json!({"type":"session.deleted","data":{"sessionID":"ses_child"}}),
            ),
        }
        assert_eq!(app.removed.as_deref(), Some("ses_parent"), "{by}");
        assert_eq!(
            app.actions.toast.as_ref().expect(by).message,
            "The explore agent was removed · back to its parent"
        );
        assert_eq!(app.session_sync_error, None);
    }
    let mut root = app();
    root.id = Some("ses_test".into());
    root.settle_session_ended("ses_test", "track ended");
    assert!(root.removed.is_none());
    assert_eq!(
        root.session_sync_error.as_deref(),
        Some("Session stream closed: track ended")
    );
}

#[test]
fn context_session_facts_read_as_ages_and_aligned_counts() {
    let mut app = app();
    let now = crate::session::epoch_millis();
    app.transcript.info = json!({"time": {"created": now - 7_200_000, "active": now - 300_000}});
    app.transcript
        .messages
        .push(json!({"id":"msg_u","type":"user","text":"go"}));
    app.transcript.messages.push(step("msg_1", 200, 0));
    app.run(Command::Context);
    let page = text(&app, (140, 60));
    let value = |label: &str| {
        let line = page
            .lines()
            .find(|line| line.trim_start().starts_with(label))
            .unwrap_or_else(|| panic!("missing {label}: {page}"));
        line.trim_start()[24..].trim_end().to_owned()
    };

    assert_eq!(value("Created"), "2h ago", "{page}");
    assert_eq!(value("Last activity"), "5m ago", "{page}");
    assert_eq!(value("User messages"), "1", "{page}");
    assert_eq!(value("Assistant messages"), "1", "{page}");
    assert!(!page.contains("Unix ms"), "{page}");
}
